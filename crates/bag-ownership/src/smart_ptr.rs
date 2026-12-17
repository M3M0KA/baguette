//! Minimal smart-pointer insertion (`Box`, `Rc`, `RcRefCell`, `Arc`, `ArcMutex`, `ArcRwLock`)
//! and `L0002` (`LintKind::ImplicitPointer`) reporting.

use std::collections::{BTreeSet, HashMap, HashSet};

use bag_bir::{
    BirCallee, BirExpr, BirExprKind, BirFn, BirFormatPart, BirLit, BirModule, BirPlace, BirStmt,
    BirStmtKind, BirType, BorrowMode, EnumId, LocalId, SmartPtrKind, StructId,
};
use bag_diag::{Diagnostic, LintKind};

use crate::{
    emit_lint, is_clone_type, is_copy_type, is_stdlib_mutating_method, peel_type,
    resolve_method_fn, root_expr_local, root_place_local, strip_ownership_wrappers,
    OwnershipConfig,
};

// ============================================================================
// Phase 1: Recursive Types -> `Box<T>` / `Option<Box<T>>`
// ============================================================================

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
enum TypeNode {
    Struct(StructId),
    Enum(EnumId),
}

#[derive(Clone, Debug)]
enum RecursiveFieldTarget {
    Struct {
        struct_id: StructId,
        field_idx: usize,
        field_name: String,
    },
    Enum {
        enum_id: EnumId,
        variant_idx: usize,
        variant_name: String,
        field_idx: usize,
        field_name: String,
    },
}

#[derive(Clone, Debug)]
enum BoxWrapShape {
    /// Field changed from `T` to `Box<T>`.
    Direct {
        inner_ty: BirType,
        boxed_ty: BirType,
    },
    /// Field changed from `Option<T>` to `Option<Box<T>>`.
    OptionInner {
        boxed_ty: BirType,
        opt_boxed_ty: BirType,
    },
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Color {
    White,
    Gray,
    Black,
}

/// Detects recursive struct/enum inline containment cycles, wraps cycle-closing back-edge fields
/// in `SmartPtrKind::Box`, inserts `WrapPtr`/`UnwrapPtr` across all functions, and emits `L0002`.
pub(crate) fn insert_recursive_boxes(
    module: &mut BirModule,
    config: &OwnershipConfig,
    diags: &mut bag_diag::DiagnosticBag,
) {
    // Build adjacency list of inline (non-heap-indirect) containment edges.
    let mut nodes: Vec<TypeNode> = Vec::new();
    for s in &module.structs {
        nodes.push(TypeNode::Struct(s.id));
    }
    for e in &module.enums {
        nodes.push(TypeNode::Enum(e.id));
    }

    let mut back_edges: Vec<RecursiveFieldTarget> = Vec::new();
    let mut color: HashMap<TypeNode, Color> = nodes.iter().map(|&n| (n, Color::White)).collect();

    for &start in &nodes {
        if color[&start] == Color::White {
            dfs_type_cycles(module, start, &mut color, &mut back_edges);
        }
    }

    if back_edges.is_empty() {
        return;
    }

    let mut wrapped_struct_fields: HashMap<(StructId, String), BoxWrapShape> = HashMap::new();
    let mut wrapped_enum_fields: HashMap<(EnumId, String, usize), BoxWrapShape> = HashMap::new();

    for target in back_edges {
        match target {
            RecursiveFieldTarget::Struct {
                struct_id,
                field_idx,
                field_name,
            } => {
                if wrapped_struct_fields.contains_key(&(struct_id, field_name.clone())) {
                    continue;
                }
                let Some(s) = module.structs.iter_mut().find(|s| s.id == struct_id) else {
                    continue;
                };
                let sname = s.name.clone();
                let field = &mut s.fields[field_idx];
                if let Some((shape, new_ty)) = wrap_recursive_field_type(&field.ty) {
                    field.ty = new_ty;
                    field.ptr = SmartPtrKind::Box;
                    let span = field.span;
                    wrapped_struct_fields.insert((struct_id, field_name.clone()), shape);
                    emit_lint(
                        Diagnostic::lint(
                            LintKind::ImplicitPointer,
                            format!(
                                "implicit `Box` inserted on recursive field `{sname}.{field_name}`"
                            ),
                        )
                        .with_primary_label(span, "recursive field wrapped in `Box`")
                        .with_help(
                            "annotate this field with `box[T]` to make heap indirection explicit",
                        ),
                        config,
                        diags,
                    );
                }
            }
            RecursiveFieldTarget::Enum {
                enum_id,
                variant_idx,
                variant_name,
                field_idx,
                field_name,
            } => {
                if wrapped_enum_fields.contains_key(&(enum_id, variant_name.clone(), field_idx)) {
                    continue;
                }
                let Some(e) = module.enums.iter_mut().find(|e| e.id == enum_id) else {
                    continue;
                };
                let ename = e.name.clone();
                let field = &mut e.variants[variant_idx].fields[field_idx];
                if let Some((shape, new_ty)) = wrap_recursive_field_type(&field.ty) {
                    field.ty = new_ty;
                    field.ptr = SmartPtrKind::Box;
                    let span = field.span;
                    wrapped_enum_fields.insert((enum_id, variant_name.clone(), field_idx), shape);
                    emit_lint(
                        Diagnostic::lint(
                            LintKind::ImplicitPointer,
                            format!(
                                "implicit `Box` inserted on recursive variant field `{ename}::{variant_name}.{field_name}`"
                            ),
                        )
                        .with_primary_label(span, "recursive field wrapped in `Box`")
                        .with_help("annotate this field with `box[T]` to make heap indirection explicit"),
                        config,
                        diags,
                    );
                }
            }
        }
    }

    // Rewrite expressions & places across every function to wrap/unwrap newly boxed fields.
    for func in &mut module.functions {
        rewrite_stmts_for_box_fields(&mut func.body, &wrapped_struct_fields, &wrapped_enum_fields);
    }
}

fn dfs_type_cycles(
    module: &BirModule,
    node: TypeNode,
    color: &mut HashMap<TypeNode, Color>,
    back_edges: &mut Vec<RecursiveFieldTarget>,
) {
    color.insert(node, Color::Gray);

    match node {
        TypeNode::Struct(sid) => {
            let fields: Vec<(usize, String, BirType)> = module
                .get_struct(sid)
                .map(|s| {
                    s.fields
                        .iter()
                        .enumerate()
                        .map(|(i, f)| (i, f.name.clone(), f.ty.clone()))
                        .collect()
                })
                .unwrap_or_default();

            for (fidx, fname, fty) in fields {
                let mut targets = Vec::new();
                collect_inline_type_targets(&fty, &mut targets);
                for t in targets {
                    match color.get(&t).copied().unwrap_or(Color::White) {
                        Color::Gray => {
                            back_edges.push(RecursiveFieldTarget::Struct {
                                struct_id: sid,
                                field_idx: fidx,
                                field_name: fname.clone(),
                            });
                        }
                        Color::White => {
                            dfs_type_cycles(module, t, color, back_edges);
                        }
                        Color::Black => {}
                    }
                }
            }
        }
        TypeNode::Enum(eid) => {
            type VariantFieldsMeta = Vec<(usize, String, BirType)>;
            let variants: Vec<(usize, String, VariantFieldsMeta)> = module
                .get_enum(eid)
                .map(|e| {
                    e.variants
                        .iter()
                        .enumerate()
                        .map(|(vi, v)| {
                            (
                                vi,
                                v.name.clone(),
                                v.fields
                                    .iter()
                                    .enumerate()
                                    .map(|(fi, f)| (fi, f.name.clone(), f.ty.clone()))
                                    .collect(),
                            )
                        })
                        .collect()
                })
                .unwrap_or_default();

            for (vidx, vname, fields) in variants {
                for (fidx, fname, fty) in fields {
                    let mut targets = Vec::new();
                    collect_inline_type_targets(&fty, &mut targets);
                    for t in targets {
                        match color.get(&t).copied().unwrap_or(Color::White) {
                            Color::Gray => {
                                back_edges.push(RecursiveFieldTarget::Enum {
                                    enum_id: eid,
                                    variant_idx: vidx,
                                    variant_name: vname.clone(),
                                    field_idx: fidx,
                                    field_name: fname.clone(),
                                });
                            }
                            Color::White => {
                                dfs_type_cycles(module, t, color, back_edges);
                            }
                            Color::Black => {}
                        }
                    }
                }
            }
        }
    }

    color.insert(node, Color::Black);
}

/// Collects inline-contained `Struct`/`Enum` nodes that contribute to type size in Rust.
/// Heap-indirect types (`SmartPtr`, `List`, `Dict`, `FnPtr`) break size recursion and are skipped.
fn collect_inline_type_targets(ty: &BirType, out: &mut Vec<TypeNode>) {
    match ty {
        BirType::Struct { id, .. } => out.push(TypeNode::Struct(*id)),
        BirType::Enum { id, .. } => out.push(TypeNode::Enum(*id)),
        BirType::Option(inner) => collect_inline_type_targets(inner, out),
        BirType::Result { ok, err } => {
            collect_inline_type_targets(ok, out);
            collect_inline_type_targets(err, out);
        }
        BirType::Tuple(elems) => {
            for e in elems {
                collect_inline_type_targets(e, out);
            }
        }
        // SmartPtr (`Box`/`Rc`/`Arc`), `List` (`Vec`), `Dict` (`HashMap`), `FnPtr`, primitives:
        // already heap-indirect or leaf scalar.
        _ => {}
    }
}

fn wrap_recursive_field_type(ty: &BirType) -> Option<(BoxWrapShape, BirType)> {
    match ty {
        BirType::SmartPtr { .. } => None,
        BirType::Option(inner) => {
            if matches!(inner.as_ref(), BirType::SmartPtr { .. }) {
                return None;
            }
            let inner_ty = inner.as_ref().clone();
            let boxed_ty = BirType::smart_ptr(SmartPtrKind::Box, inner_ty.clone());
            let opt_boxed_ty = BirType::option(boxed_ty.clone());
            Some((
                BoxWrapShape::OptionInner {
                    boxed_ty,
                    opt_boxed_ty: opt_boxed_ty.clone(),
                },
                opt_boxed_ty,
            ))
        }
        other => {
            let inner_ty = other.clone();
            let boxed_ty = BirType::smart_ptr(SmartPtrKind::Box, inner_ty.clone());
            Some((
                BoxWrapShape::Direct {
                    inner_ty,
                    boxed_ty: boxed_ty.clone(),
                },
                boxed_ty,
            ))
        }
    }
}

fn apply_box_wrap(expr: BirExpr, shape: &BoxWrapShape) -> BirExpr {
    let span = expr.span;
    match shape {
        BoxWrapShape::Direct { boxed_ty, .. } => {
            if matches!(expr.kind, BirExprKind::WrapPtr { .. })
                || matches!(expr.ty, BirType::SmartPtr { .. })
            {
                return expr;
            }
            BirExpr::new(
                BirExprKind::WrapPtr {
                    kind: SmartPtrKind::Box,
                    expr: Box::new(expr),
                    implicit: true,
                },
                boxed_ty.clone(),
                span,
            )
        }
        BoxWrapShape::OptionInner {
            boxed_ty,
            opt_boxed_ty,
            ..
        } => match expr.kind {
            BirExprKind::Lit(BirLit::None) => {
                BirExpr::new(BirExprKind::Lit(BirLit::None), opt_boxed_ty.clone(), span)
            }
            BirExprKind::Some(inner) => {
                let inner_span = inner.span;
                let wrapped_inner = if matches!(inner.kind, BirExprKind::WrapPtr { .. })
                    || matches!(inner.ty, BirType::SmartPtr { .. })
                {
                    *inner
                } else {
                    BirExpr::new(
                        BirExprKind::WrapPtr {
                            kind: SmartPtrKind::Box,
                            expr: inner,
                            implicit: true,
                        },
                        boxed_ty.clone(),
                        inner_span,
                    )
                };
                BirExpr::new(
                    BirExprKind::Some(Box::new(wrapped_inner)),
                    opt_boxed_ty.clone(),
                    span,
                )
            }
            _ => {
                if expr.ty == *opt_boxed_ty {
                    expr
                } else if !matches!(expr.ty, BirType::Option(_)) {
                    let wrapped_inner = BirExpr::new(
                        BirExprKind::WrapPtr {
                            kind: SmartPtrKind::Box,
                            expr: Box::new(expr),
                            implicit: true,
                        },
                        boxed_ty.clone(),
                        span,
                    );
                    BirExpr::new(
                        BirExprKind::Some(Box::new(wrapped_inner)),
                        opt_boxed_ty.clone(),
                        span,
                    )
                } else {
                    expr
                }
            }
        },
    }
}

fn rewrite_stmts_for_box_fields(
    stmts: &mut [BirStmt],
    sfields: &HashMap<(StructId, String), BoxWrapShape>,
    efields: &HashMap<(EnumId, String, usize), BoxWrapShape>,
) {
    for stmt in stmts {
        match &mut stmt.kind {
            BirStmtKind::Let { value, .. } => {
                rewrite_expr_for_box_fields(value, sfields, efields);
            }
            BirStmtKind::Assign { target, value } => {
                rewrite_place_indices_for_box(target, sfields, efields);
                rewrite_expr_for_box_fields(value, sfields, efields);
                if let BirPlace::Field { field, .. } = target {
                    // Check if assigning directly to a wrapped struct field.
                    if let Some((_, shape)) = sfields.iter().find(|((_, f), _)| f == field) {
                        let old = std::mem::replace(
                            value,
                            BirExpr::new(BirExprKind::Lit(BirLit::Unit), BirType::Unit, value.span),
                        );
                        *value = apply_box_wrap(old, shape);
                    }
                }
            }
            BirStmtKind::AugAssign { target, value, .. } => {
                rewrite_place_indices_for_box(target, sfields, efields);
                rewrite_expr_for_box_fields(value, sfields, efields);
            }
            BirStmtKind::Expr(e) | BirStmtKind::Raise(e) => {
                rewrite_expr_for_box_fields(e, sfields, efields);
            }
            BirStmtKind::Return(Some(e)) => {
                rewrite_expr_for_box_fields(e, sfields, efields);
            }
            BirStmtKind::If {
                cond,
                then_body,
                else_body,
            } => {
                rewrite_expr_for_box_fields(cond, sfields, efields);
                rewrite_stmts_for_box_fields(then_body, sfields, efields);
                rewrite_stmts_for_box_fields(else_body, sfields, efields);
            }
            BirStmtKind::While { cond, body } => {
                rewrite_expr_for_box_fields(cond, sfields, efields);
                rewrite_stmts_for_box_fields(body, sfields, efields);
            }
            BirStmtKind::For { iter, body, .. } => {
                rewrite_expr_for_box_fields(iter, sfields, efields);
                rewrite_stmts_for_box_fields(body, sfields, efields);
            }
            BirStmtKind::Match { scrutinee, arms } => {
                rewrite_expr_for_box_fields(scrutinee, sfields, efields);
                for arm in arms {
                    if let Some(g) = &mut arm.guard {
                        rewrite_expr_for_box_fields(g, sfields, efields);
                    }
                    rewrite_stmts_for_box_fields(&mut arm.body, sfields, efields);
                }
            }
            BirStmtKind::WithScope { resource, body, .. } => {
                rewrite_expr_for_box_fields(resource, sfields, efields);
                rewrite_stmts_for_box_fields(body, sfields, efields);
            }
            BirStmtKind::Spawn { body, .. } | BirStmtKind::UnsafeBlock { body } => {
                rewrite_stmts_for_box_fields(body, sfields, efields);
            }
            BirStmtKind::Return(None)
            | BirStmtKind::Break
            | BirStmtKind::Continue
            | BirStmtKind::InlineRust { .. } => {}
        }
    }
}

fn rewrite_place_indices_for_box(
    place: &mut BirPlace,
    sfields: &HashMap<(StructId, String), BoxWrapShape>,
    efields: &HashMap<(EnumId, String, usize), BoxWrapShape>,
) {
    match place {
        BirPlace::Local(_) => {}
        BirPlace::Field { base, .. } | BirPlace::Deref(base) => {
            rewrite_place_indices_for_box(base, sfields, efields);
        }
        BirPlace::Index { base, index } => {
            rewrite_place_indices_for_box(base, sfields, efields);
            rewrite_expr_for_box_fields(index, sfields, efields);
        }
    }
}

fn rewrite_expr_for_box_fields(
    expr: &mut BirExpr,
    sfields: &HashMap<(StructId, String), BoxWrapShape>,
    efields: &HashMap<(EnumId, String, usize), BoxWrapShape>,
) {
    match &mut expr.kind {
        BirExprKind::StructInit {
            struct_id, fields, ..
        } => {
            for (fname, fval) in fields {
                rewrite_expr_for_box_fields(fval, sfields, efields);
                if let Some(shape) = sfields.get(&(*struct_id, fname.clone())) {
                    let old = std::mem::replace(
                        fval,
                        BirExpr::new(BirExprKind::Lit(BirLit::Unit), BirType::Unit, fval.span),
                    );
                    *fval = apply_box_wrap(old, shape);
                }
            }
        }
        BirExprKind::EnumInit {
            enum_id,
            variant,
            fields,
            ..
        } => {
            for (idx, (_, fval)) in fields.iter_mut().enumerate() {
                rewrite_expr_for_box_fields(fval, sfields, efields);
                if let Some(shape) = efields.get(&(*enum_id, variant.clone(), idx)) {
                    let old = std::mem::replace(
                        fval,
                        BirExpr::new(BirExprKind::Lit(BirLit::Unit), BirType::Unit, fval.span),
                    );
                    *fval = apply_box_wrap(old, shape);
                }
            }
        }
        BirExprKind::Field { base, field } => {
            rewrite_expr_for_box_fields(base, sfields, efields);
            if let BirType::Struct { id, .. } = peel_type(&base.ty) {
                if let Some(shape) = sfields.get(&(*id, field.clone())) {
                    let span = expr.span;
                    match shape {
                        BoxWrapShape::Direct { inner_ty, boxed_ty } => {
                            let inner_field = BirExpr::new(
                                std::mem::replace(&mut expr.kind, BirExprKind::Lit(BirLit::Unit)),
                                boxed_ty.clone(),
                                span,
                            );
                            expr.kind = BirExprKind::UnwrapPtr {
                                kind: SmartPtrKind::Box,
                                expr: Box::new(inner_field),
                                mutable: false,
                            };
                            expr.ty = inner_ty.clone();
                        }
                        BoxWrapShape::OptionInner { opt_boxed_ty, .. } => {
                            expr.ty = opt_boxed_ty.clone();
                        }
                    }
                }
            }
        }
        BirExprKind::Move(e)
        | BirExprKind::Copy(e)
        | BirExprKind::Borrow(e)
        | BirExprKind::MutBorrow(e)
        | BirExprKind::Clone { expr: e, .. }
        | BirExprKind::WrapPtr { expr: e, .. }
        | BirExprKind::UnwrapPtr { expr: e, .. }
        | BirExprKind::Unary { operand: e, .. }
        | BirExprKind::Cast { expr: e, .. }
        | BirExprKind::Some(e)
        | BirExprKind::Ok(e)
        | BirExprKind::Err(e)
        | BirExprKind::TryPropagate(e)
        | BirExprKind::Await { inner: e }
        | BirExprKind::Raise(e) => rewrite_expr_for_box_fields(e, sfields, efields),
        BirExprKind::Binary { lhs, rhs, .. }
        | BirExprKind::Index {
            base: lhs,
            index: rhs,
        } => {
            rewrite_expr_for_box_fields(lhs, sfields, efields);
            rewrite_expr_for_box_fields(rhs, sfields, efields);
        }
        BirExprKind::Call { callee, args, .. } => {
            match callee {
                BirCallee::Method { receiver, .. } | BirCallee::Value(receiver) => {
                    rewrite_expr_for_box_fields(receiver, sfields, efields);
                }
                _ => {}
            }
            for a in args {
                rewrite_expr_for_box_fields(a, sfields, efields);
            }
        }
        BirExprKind::Tuple(es) | BirExprKind::List(es) => {
            for e in es {
                rewrite_expr_for_box_fields(e, sfields, efields);
            }
        }
        BirExprKind::Dict(entries) => {
            for (k, v) in entries {
                rewrite_expr_for_box_fields(k, sfields, efields);
                rewrite_expr_for_box_fields(v, sfields, efields);
            }
        }
        BirExprKind::Format { parts } => {
            for p in parts {
                if let BirFormatPart::Expr { expr: e, .. } = p {
                    rewrite_expr_for_box_fields(e, sfields, efields);
                }
            }
        }
        BirExprKind::Range { start, end, .. } => {
            if let Some(s) = start {
                rewrite_expr_for_box_fields(s, sfields, efields);
            }
            if let Some(e) = end {
                rewrite_expr_for_box_fields(e, sfields, efields);
            }
        }
        BirExprKind::IfExpr {
            cond,
            then_expr,
            else_expr,
        } => {
            rewrite_expr_for_box_fields(cond, sfields, efields);
            rewrite_expr_for_box_fields(then_expr, sfields, efields);
            rewrite_expr_for_box_fields(else_expr, sfields, efields);
        }
        BirExprKind::Block { stmts, tail } | BirExprKind::UnsafeBlock { body: stmts, tail } => {
            rewrite_stmts_for_box_fields(stmts, sfields, efields);
            if let Some(t) = tail {
                rewrite_expr_for_box_fields(t, sfields, efields);
            }
        }
        BirExprKind::Spawn { body, .. } => {
            rewrite_stmts_for_box_fields(body, sfields, efields);
        }
        BirExprKind::Closure { body, .. } => {
            rewrite_expr_for_box_fields(body, sfields, efields);
        }
        BirExprKind::Lit(_)
        | BirExprKind::Local(_)
        | BirExprKind::ExternalPath(_)
        | BirExprKind::InlineRust { .. } => {}
    }
}

// ============================================================================
// Phase 2A: Cross-Thread Sharing (`Spawn`) -> `Arc` / `ArcMutex` / `ArcRwLock`
// ============================================================================

#[derive(Default, Debug)]
struct SpawnLocalStats {
    spawn_count: usize,
    mutated_in_spawn: bool,
    mutated_outside: bool,
    used_after_spawn: bool,
    read_count: usize,
    write_count: usize,
}

/// Analyzes `Spawn` blocks in every function, wrapping shared captured locals in the minimal
/// thread-safe smart pointer (`Arc`, `ArcMutex`, or `ArcRwLock`) and emitting `L0002` when
/// implicit. Explicit `shared[T]` locals are upgraded silently without `L0002`.
pub(crate) fn insert_spawn_smart_ptrs(
    module: &mut BirModule,
    config: &OwnershipConfig,
    diags: &mut bag_diag::DiagnosticBag,
) {
    let user_mut_methods: HashSet<String> = module
        .functions
        .iter()
        .filter(|f| fn_mutates_self(f))
        .map(|f| f.name.clone())
        .collect();

    let fn_count = module.functions.len();
    for fidx in 0..fn_count {
        // First ensure all `Spawn.captured` lists accurately reflect outer locals referenced inside.
        let param_ids: HashSet<LocalId> = module.functions[fidx]
            .params
            .iter()
            .map(|p| p.local)
            .collect();
        populate_spawn_captures(&mut module.functions[fidx].body, &param_ids);

        let mut stats: HashMap<LocalId, SpawnLocalStats> = HashMap::new();
        collect_spawn_stats(
            &module.functions[fidx].body,
            false,
            false,
            &user_mut_methods,
            &mut HashSet::new(),
            &mut stats,
        );

        if stats.is_empty() {
            continue;
        }

        // Determine which captured locals need `Arc` / `ArcMutex` / `ArcRwLock`.
        let mut upgrades: HashMap<LocalId, LocalWrapInfo> = HashMap::new();
        let func_generics = module.functions[fidx].generics.clone();

        for (lid, st) in &stats {
            let Some(local) = module.functions[fidx].local(*lid) else {
                continue;
            };
            let is_explicit_shared =
                matches!(
                    local.ptr,
                    SmartPtrKind::Rc
                        | SmartPtrKind::RcRefCell
                        | SmartPtrKind::Arc
                        | SmartPtrKind::ArcMutex
                        | SmartPtrKind::ArcRwLock
                ) && local_has_explicit_wrap(&module.functions[fidx].body, *lid);

            let inner_ty = match &local.ty {
                BirType::SmartPtr { inner, .. } => inner.as_ref().clone(),
                other => other.clone(),
            };
            let is_copy = is_copy_type(&inner_ty, module, &func_generics);

            let chosen = if is_copy
                && !st.mutated_in_spawn
                && !(st.mutated_outside && st.used_after_spawn)
            {
                if is_explicit_shared {
                    Some(SmartPtrKind::Arc)
                } else {
                    None
                }
            } else if st.mutated_in_spawn
                || (st.mutated_outside && (st.used_after_spawn || st.spawn_count >= 1))
            {
                if st.read_count >= 3 && st.read_count > st.write_count * 2 {
                    Some(SmartPtrKind::ArcRwLock)
                } else {
                    Some(SmartPtrKind::ArcMutex)
                }
            } else if st.spawn_count >= 2 || st.used_after_spawn || is_explicit_shared {
                Some(SmartPtrKind::Arc)
            } else {
                None
            };

            if let Some(kind) = chosen {
                upgrades.insert(
                    *lid,
                    LocalWrapInfo {
                        kind,
                        inner_ty,
                        is_explicit: is_explicit_shared,
                        is_alias: false,
                    },
                );
            }
        }

        if upgrades.is_empty() {
            continue;
        }

        let func = &mut module.functions[fidx];
        // Sort deterministically by LocalId for reproducible diagnostics.
        let mut ordered_lids: Vec<LocalId> = upgrades.keys().copied().collect();
        ordered_lids.sort();

        for lid in ordered_lids {
            let info = upgrades[&lid].clone();
            if let Some(loc) = func.locals.iter_mut().find(|l| l.id == lid) {
                loc.ty = BirType::smart_ptr(info.kind, info.inner_ty);
                loc.ptr = info.kind;
                if !info.is_explicit {
                    emit_lint(
                        Diagnostic::lint(
                            LintKind::ImplicitPointer,
                            format!(
                                "implicit `{}` inserted on `{}` for cross-thread sharing in `spawn`",
                                info.kind, loc.name
                            ),
                        )
                        .with_primary_label(
                            loc.span,
                            format!("shared across `spawn` via `{}`", info.kind),
                        )
                        .with_help(
                            "annotate with `shared[T]` to opt in explicitly without this lint",
                        ),
                        config,
                        diags,
                    );
                }
            }
        }

        // Rewrite `Let` initializers and all reads/writes of upgraded locals.
        rewrite_stmts_for_wrapped_locals(
            &mut func.body,
            &upgrades,
            &HashSet::new(),
            &user_mut_methods,
        );
    }
}

/// Ensures every `Spawn` statement/expression populates its `captured` vector with all outer
/// locals referenced inside its body.
fn populate_spawn_captures(stmts: &mut [BirStmt], outer_declared: &HashSet<LocalId>) {
    let mut declared = outer_declared.clone();
    for stmt in stmts {
        match &mut stmt.kind {
            BirStmtKind::Let { local, value } => {
                populate_expr_spawn_captures(value, &declared);
                declared.insert(*local);
            }
            BirStmtKind::Assign { value, .. } | BirStmtKind::AugAssign { value, .. } => {
                populate_expr_spawn_captures(value, &declared);
            }
            BirStmtKind::Expr(e) | BirStmtKind::Raise(e) => {
                populate_expr_spawn_captures(e, &declared);
            }
            BirStmtKind::Return(Some(e)) => {
                populate_expr_spawn_captures(e, &declared);
            }
            BirStmtKind::If {
                cond,
                then_body,
                else_body,
            } => {
                populate_expr_spawn_captures(cond, &declared);
                populate_spawn_captures(then_body, &declared);
                populate_spawn_captures(else_body, &declared);
            }
            BirStmtKind::While { cond, body } => {
                populate_expr_spawn_captures(cond, &declared);
                populate_spawn_captures(body, &declared);
            }
            BirStmtKind::For {
                binding,
                iter,
                body,
                ..
            } => {
                populate_expr_spawn_captures(iter, &declared);
                let mut inner = declared.clone();
                inner.insert(*binding);
                populate_spawn_captures(body, &inner);
            }
            BirStmtKind::Match { scrutinee, arms } => {
                populate_expr_spawn_captures(scrutinee, &declared);
                for arm in arms {
                    let mut inner = declared.clone();
                    collect_pattern_binds(&arm.pattern, &mut inner);
                    if let Some(g) = &mut arm.guard {
                        populate_expr_spawn_captures(g, &inner);
                    }
                    populate_spawn_captures(&mut arm.body, &inner);
                }
            }
            BirStmtKind::WithScope {
                binding,
                resource,
                body,
            } => {
                populate_expr_spawn_captures(resource, &declared);
                let mut inner = declared.clone();
                if let Some(b) = binding {
                    inner.insert(*b);
                }
                populate_spawn_captures(body, &inner);
            }
            BirStmtKind::Spawn { body, captured } => {
                let mut refs = BTreeSet::new();
                for &c in captured.iter() {
                    refs.insert(c);
                }
                collect_referenced_outer_locals(body, &declared, &mut refs);
                *captured = refs.into_iter().collect();
                populate_spawn_captures(body, &declared);
            }
            BirStmtKind::UnsafeBlock { body } => {
                populate_spawn_captures(body, &declared);
            }
            BirStmtKind::Return(None)
            | BirStmtKind::Break
            | BirStmtKind::Continue
            | BirStmtKind::InlineRust { .. } => {}
        }
    }
}

fn populate_expr_spawn_captures(expr: &mut BirExpr, declared: &HashSet<LocalId>) {
    match &mut expr.kind {
        BirExprKind::Spawn { body, captured } => {
            let mut refs = BTreeSet::new();
            for &c in captured.iter() {
                refs.insert(c);
            }
            collect_referenced_outer_locals(body, declared, &mut refs);
            *captured = refs.into_iter().collect();
            populate_spawn_captures(body, declared);
        }
        BirExprKind::Block { stmts, tail } | BirExprKind::UnsafeBlock { body: stmts, tail } => {
            populate_spawn_captures(stmts, declared);
            if let Some(t) = tail {
                populate_expr_spawn_captures(t, declared);
            }
        }
        BirExprKind::Move(e)
        | BirExprKind::Copy(e)
        | BirExprKind::Borrow(e)
        | BirExprKind::MutBorrow(e)
        | BirExprKind::Clone { expr: e, .. }
        | BirExprKind::WrapPtr { expr: e, .. }
        | BirExprKind::UnwrapPtr { expr: e, .. }
        | BirExprKind::Unary { operand: e, .. }
        | BirExprKind::Cast { expr: e, .. }
        | BirExprKind::Field { base: e, .. }
        | BirExprKind::Some(e)
        | BirExprKind::Ok(e)
        | BirExprKind::Err(e)
        | BirExprKind::TryPropagate(e)
        | BirExprKind::Await { inner: e }
        | BirExprKind::Raise(e) => populate_expr_spawn_captures(e, declared),
        BirExprKind::Binary { lhs, rhs, .. }
        | BirExprKind::Index {
            base: lhs,
            index: rhs,
        } => {
            populate_expr_spawn_captures(lhs, declared);
            populate_expr_spawn_captures(rhs, declared);
        }
        BirExprKind::Call { callee, args, .. } => {
            match callee {
                BirCallee::Method { receiver, .. } | BirCallee::Value(receiver) => {
                    populate_expr_spawn_captures(receiver, declared);
                }
                _ => {}
            }
            for a in args {
                populate_expr_spawn_captures(a, declared);
            }
        }
        BirExprKind::StructInit { fields, .. } => {
            for (_, e) in fields {
                populate_expr_spawn_captures(e, declared);
            }
        }
        BirExprKind::EnumInit { fields, .. } => {
            for (_, e) in fields {
                populate_expr_spawn_captures(e, declared);
            }
        }
        BirExprKind::Tuple(es) | BirExprKind::List(es) => {
            for e in es {
                populate_expr_spawn_captures(e, declared);
            }
        }
        BirExprKind::Dict(entries) => {
            for (k, v) in entries {
                populate_expr_spawn_captures(k, declared);
                populate_expr_spawn_captures(v, declared);
            }
        }
        BirExprKind::Format { parts } => {
            for p in parts {
                if let BirFormatPart::Expr { expr: e, .. } = p {
                    populate_expr_spawn_captures(e, declared);
                }
            }
        }
        BirExprKind::Range { start, end, .. } => {
            if let Some(s) = start {
                populate_expr_spawn_captures(s, declared);
            }
            if let Some(e) = end {
                populate_expr_spawn_captures(e, declared);
            }
        }
        BirExprKind::IfExpr {
            cond,
            then_expr,
            else_expr,
        } => {
            populate_expr_spawn_captures(cond, declared);
            populate_expr_spawn_captures(then_expr, declared);
            populate_expr_spawn_captures(else_expr, declared);
        }
        BirExprKind::Closure { body, .. } => {
            populate_expr_spawn_captures(body, declared);
        }
        BirExprKind::Lit(_)
        | BirExprKind::Local(_)
        | BirExprKind::ExternalPath(_)
        | BirExprKind::InlineRust { .. } => {}
    }
}

fn collect_pattern_binds(pat: &bag_bir::BirPattern, out: &mut HashSet<LocalId>) {
    match pat {
        bag_bir::BirPattern::Bind { local, .. } => {
            out.insert(*local);
        }
        bag_bir::BirPattern::Tuple(ps) | bag_bir::BirPattern::Or(ps) => {
            for p in ps {
                collect_pattern_binds(p, out);
            }
        }
        bag_bir::BirPattern::Variant { fields, .. } => {
            for (_, p) in fields {
                collect_pattern_binds(p, out);
            }
        }
        bag_bir::BirPattern::Struct { fields, .. } => {
            for (_, p) in fields {
                collect_pattern_binds(p, out);
            }
        }
        bag_bir::BirPattern::Wildcard | bag_bir::BirPattern::Literal(_) => {}
    }
}

fn collect_referenced_outer_locals(
    stmts: &[BirStmt],
    outer: &HashSet<LocalId>,
    out: &mut BTreeSet<LocalId>,
) {
    for stmt in stmts {
        match &stmt.kind {
            BirStmtKind::Let { value, .. } => collect_expr_outer_locals(value, outer, out),
            BirStmtKind::Assign { target, value }
            | BirStmtKind::AugAssign { target, value, .. } => {
                collect_place_outer_locals(target, outer, out);
                collect_expr_outer_locals(value, outer, out);
            }
            BirStmtKind::Expr(e) | BirStmtKind::Raise(e) => {
                collect_expr_outer_locals(e, outer, out);
            }
            BirStmtKind::Return(Some(e)) => collect_expr_outer_locals(e, outer, out),
            BirStmtKind::If {
                cond,
                then_body,
                else_body,
            } => {
                collect_expr_outer_locals(cond, outer, out);
                collect_referenced_outer_locals(then_body, outer, out);
                collect_referenced_outer_locals(else_body, outer, out);
            }
            BirStmtKind::While { cond, body } => {
                collect_expr_outer_locals(cond, outer, out);
                collect_referenced_outer_locals(body, outer, out);
            }
            BirStmtKind::For { iter, body, .. } => {
                collect_expr_outer_locals(iter, outer, out);
                collect_referenced_outer_locals(body, outer, out);
            }
            BirStmtKind::Match { scrutinee, arms } => {
                collect_expr_outer_locals(scrutinee, outer, out);
                for arm in arms {
                    if let Some(g) = &arm.guard {
                        collect_expr_outer_locals(g, outer, out);
                    }
                    collect_referenced_outer_locals(&arm.body, outer, out);
                }
            }
            BirStmtKind::WithScope { resource, body, .. } => {
                collect_expr_outer_locals(resource, outer, out);
                collect_referenced_outer_locals(body, outer, out);
            }
            BirStmtKind::Spawn { body, captured } => {
                for &c in captured {
                    if outer.contains(&c) {
                        out.insert(c);
                    }
                }
                collect_referenced_outer_locals(body, outer, out);
            }
            BirStmtKind::UnsafeBlock { body } => {
                collect_referenced_outer_locals(body, outer, out);
            }
            BirStmtKind::Return(None)
            | BirStmtKind::Break
            | BirStmtKind::Continue
            | BirStmtKind::InlineRust { .. } => {}
        }
    }
}

fn collect_place_outer_locals(
    place: &BirPlace,
    outer: &HashSet<LocalId>,
    out: &mut BTreeSet<LocalId>,
) {
    match place {
        BirPlace::Local(id) => {
            if outer.contains(id) {
                out.insert(*id);
            }
        }
        BirPlace::Field { base, .. } | BirPlace::Deref(base) => {
            collect_place_outer_locals(base, outer, out);
        }
        BirPlace::Index { base, index } => {
            collect_place_outer_locals(base, outer, out);
            collect_expr_outer_locals(index, outer, out);
        }
    }
}

fn collect_expr_outer_locals(
    expr: &BirExpr,
    outer: &HashSet<LocalId>,
    out: &mut BTreeSet<LocalId>,
) {
    match &expr.kind {
        BirExprKind::Local(id) => {
            if outer.contains(id) {
                out.insert(*id);
            }
        }
        BirExprKind::Move(e)
        | BirExprKind::Copy(e)
        | BirExprKind::Borrow(e)
        | BirExprKind::MutBorrow(e)
        | BirExprKind::Clone { expr: e, .. }
        | BirExprKind::WrapPtr { expr: e, .. }
        | BirExprKind::UnwrapPtr { expr: e, .. }
        | BirExprKind::Unary { operand: e, .. }
        | BirExprKind::Cast { expr: e, .. }
        | BirExprKind::Field { base: e, .. }
        | BirExprKind::Some(e)
        | BirExprKind::Ok(e)
        | BirExprKind::Err(e)
        | BirExprKind::TryPropagate(e)
        | BirExprKind::Await { inner: e }
        | BirExprKind::Raise(e) => collect_expr_outer_locals(e, outer, out),
        BirExprKind::Binary { lhs, rhs, .. }
        | BirExprKind::Index {
            base: lhs,
            index: rhs,
        } => {
            collect_expr_outer_locals(lhs, outer, out);
            collect_expr_outer_locals(rhs, outer, out);
        }
        BirExprKind::Call { callee, args, .. } => {
            match callee {
                BirCallee::Method { receiver, .. } | BirCallee::Value(receiver) => {
                    collect_expr_outer_locals(receiver, outer, out);
                }
                _ => {}
            }
            for a in args {
                collect_expr_outer_locals(a, outer, out);
            }
        }
        BirExprKind::StructInit { fields, .. } => {
            for (_, e) in fields {
                collect_expr_outer_locals(e, outer, out);
            }
        }
        BirExprKind::EnumInit { fields, .. } => {
            for (_, e) in fields {
                collect_expr_outer_locals(e, outer, out);
            }
        }
        BirExprKind::Tuple(es) | BirExprKind::List(es) => {
            for e in es {
                collect_expr_outer_locals(e, outer, out);
            }
        }
        BirExprKind::Dict(entries) => {
            for (k, v) in entries {
                collect_expr_outer_locals(k, outer, out);
                collect_expr_outer_locals(v, outer, out);
            }
        }
        BirExprKind::Format { parts } => {
            for p in parts {
                if let BirFormatPart::Expr { expr: e, .. } = p {
                    collect_expr_outer_locals(e, outer, out);
                }
            }
        }
        BirExprKind::Range { start, end, .. } => {
            if let Some(s) = start {
                collect_expr_outer_locals(s, outer, out);
            }
            if let Some(e) = end {
                collect_expr_outer_locals(e, outer, out);
            }
        }
        BirExprKind::IfExpr {
            cond,
            then_expr,
            else_expr,
        } => {
            collect_expr_outer_locals(cond, outer, out);
            collect_expr_outer_locals(then_expr, outer, out);
            collect_expr_outer_locals(else_expr, outer, out);
        }
        BirExprKind::Block { stmts, tail } | BirExprKind::UnsafeBlock { body: stmts, tail } => {
            collect_referenced_outer_locals(stmts, outer, out);
            if let Some(t) = tail {
                collect_expr_outer_locals(t, outer, out);
            }
        }
        BirExprKind::Spawn { body, captured } => {
            for &c in captured {
                if outer.contains(&c) {
                    out.insert(c);
                }
            }
            collect_referenced_outer_locals(body, outer, out);
        }
        BirExprKind::Closure { body, .. } => {
            collect_expr_outer_locals(body, outer, out);
        }
        BirExprKind::Lit(_) | BirExprKind::ExternalPath(_) | BirExprKind::InlineRust { .. } => {}
    }
}

fn collect_spawn_stats(
    stmts: &[BirStmt],
    in_spawn: bool,
    in_loop: bool,
    user_mut_methods: &HashSet<String>,
    already_spawned: &mut HashSet<LocalId>,
    stats: &mut HashMap<LocalId, SpawnLocalStats>,
) {
    for stmt in stmts {
        match &stmt.kind {
            BirStmtKind::Spawn { body, captured } => {
                for &c in captured {
                    let entry = stats.entry(c).or_default();
                    entry.spawn_count += if in_loop { 2 } else { 1 };
                    already_spawned.insert(c);
                }
                collect_spawn_stats(
                    body,
                    true,
                    in_loop,
                    user_mut_methods,
                    already_spawned,
                    stats,
                );
            }
            BirStmtKind::Let { value, .. } => {
                scan_expr_spawn_stats(
                    value,
                    in_spawn,
                    in_loop,
                    user_mut_methods,
                    already_spawned,
                    stats,
                );
            }
            BirStmtKind::Assign { target, value }
            | BirStmtKind::AugAssign { target, value, .. } => {
                let root = root_place_local(target);
                if in_spawn {
                    if let Some(entry) = stats.get_mut(&root) {
                        entry.mutated_in_spawn = true;
                        entry.write_count += 1;
                    }
                } else if already_spawned.contains(&root) {
                    if let Some(entry) = stats.get_mut(&root) {
                        entry.used_after_spawn = true;
                        entry.mutated_outside = true;
                        entry.write_count += 1;
                    }
                }
                scan_place_indices_spawn(
                    target,
                    in_spawn,
                    in_loop,
                    user_mut_methods,
                    already_spawned,
                    stats,
                );
                scan_expr_spawn_stats(
                    value,
                    in_spawn,
                    in_loop,
                    user_mut_methods,
                    already_spawned,
                    stats,
                );
            }
            BirStmtKind::Expr(e) | BirStmtKind::Raise(e) => {
                scan_expr_spawn_stats(
                    e,
                    in_spawn,
                    in_loop,
                    user_mut_methods,
                    already_spawned,
                    stats,
                );
            }
            BirStmtKind::Return(Some(e)) => {
                scan_expr_spawn_stats(
                    e,
                    in_spawn,
                    in_loop,
                    user_mut_methods,
                    already_spawned,
                    stats,
                );
            }
            BirStmtKind::If {
                cond,
                then_body,
                else_body,
            } => {
                scan_expr_spawn_stats(
                    cond,
                    in_spawn,
                    in_loop,
                    user_mut_methods,
                    already_spawned,
                    stats,
                );
                collect_spawn_stats(
                    then_body,
                    in_spawn,
                    in_loop,
                    user_mut_methods,
                    already_spawned,
                    stats,
                );
                collect_spawn_stats(
                    else_body,
                    in_spawn,
                    in_loop,
                    user_mut_methods,
                    already_spawned,
                    stats,
                );
            }
            BirStmtKind::While { cond, body } => {
                scan_expr_spawn_stats(
                    cond,
                    in_spawn,
                    true,
                    user_mut_methods,
                    already_spawned,
                    stats,
                );
                collect_spawn_stats(
                    body,
                    in_spawn,
                    true,
                    user_mut_methods,
                    already_spawned,
                    stats,
                );
            }
            BirStmtKind::For { iter, body, .. } => {
                scan_expr_spawn_stats(
                    iter,
                    in_spawn,
                    true,
                    user_mut_methods,
                    already_spawned,
                    stats,
                );
                collect_spawn_stats(
                    body,
                    in_spawn,
                    true,
                    user_mut_methods,
                    already_spawned,
                    stats,
                );
            }
            BirStmtKind::Match { scrutinee, arms } => {
                scan_expr_spawn_stats(
                    scrutinee,
                    in_spawn,
                    in_loop,
                    user_mut_methods,
                    already_spawned,
                    stats,
                );
                for arm in arms {
                    if let Some(g) = &arm.guard {
                        scan_expr_spawn_stats(
                            g,
                            in_spawn,
                            in_loop,
                            user_mut_methods,
                            already_spawned,
                            stats,
                        );
                    }
                    collect_spawn_stats(
                        &arm.body,
                        in_spawn,
                        in_loop,
                        user_mut_methods,
                        already_spawned,
                        stats,
                    );
                }
            }
            BirStmtKind::WithScope { resource, body, .. } => {
                scan_expr_spawn_stats(
                    resource,
                    in_spawn,
                    in_loop,
                    user_mut_methods,
                    already_spawned,
                    stats,
                );
                collect_spawn_stats(
                    body,
                    in_spawn,
                    in_loop,
                    user_mut_methods,
                    already_spawned,
                    stats,
                );
            }
            BirStmtKind::UnsafeBlock { body } => {
                collect_spawn_stats(
                    body,
                    in_spawn,
                    in_loop,
                    user_mut_methods,
                    already_spawned,
                    stats,
                );
            }
            BirStmtKind::Return(None)
            | BirStmtKind::Break
            | BirStmtKind::Continue
            | BirStmtKind::InlineRust { .. } => {}
        }
    }
}

fn scan_place_indices_spawn(
    place: &BirPlace,
    in_spawn: bool,
    in_loop: bool,
    user_mut_methods: &HashSet<String>,
    already_spawned: &mut HashSet<LocalId>,
    stats: &mut HashMap<LocalId, SpawnLocalStats>,
) {
    match place {
        BirPlace::Local(_) => {}
        BirPlace::Field { base, .. } | BirPlace::Deref(base) => {
            scan_place_indices_spawn(
                base,
                in_spawn,
                in_loop,
                user_mut_methods,
                already_spawned,
                stats,
            );
        }
        BirPlace::Index { base, index } => {
            scan_place_indices_spawn(
                base,
                in_spawn,
                in_loop,
                user_mut_methods,
                already_spawned,
                stats,
            );
            scan_expr_spawn_stats(
                index,
                in_spawn,
                in_loop,
                user_mut_methods,
                already_spawned,
                stats,
            );
        }
    }
}

fn scan_expr_spawn_stats(
    expr: &BirExpr,
    in_spawn: bool,
    in_loop: bool,
    user_mut_methods: &HashSet<String>,
    already_spawned: &mut HashSet<LocalId>,
    stats: &mut HashMap<LocalId, SpawnLocalStats>,
) {
    match &expr.kind {
        BirExprKind::Spawn { body, captured } => {
            for &c in captured {
                let entry = stats.entry(c).or_default();
                entry.spawn_count += if in_loop { 2 } else { 1 };
                already_spawned.insert(c);
            }
            collect_spawn_stats(
                body,
                true,
                in_loop,
                user_mut_methods,
                already_spawned,
                stats,
            );
        }
        BirExprKind::Local(lid) => {
            if in_spawn {
                if let Some(entry) = stats.get_mut(lid) {
                    entry.read_count += 1;
                }
            } else if already_spawned.contains(lid) {
                if let Some(entry) = stats.get_mut(lid) {
                    entry.used_after_spawn = true;
                    entry.read_count += 1;
                }
            }
        }
        BirExprKind::Call { callee, args, .. } => {
            match callee {
                BirCallee::Method { receiver, name } => {
                    if is_stdlib_mutating_method(name) || user_mut_methods.contains(name) {
                        if let Some(root) = root_expr_local(receiver) {
                            if in_spawn {
                                if let Some(entry) = stats.get_mut(&root) {
                                    entry.mutated_in_spawn = true;
                                    entry.write_count += 1;
                                }
                            } else if already_spawned.contains(&root) {
                                if let Some(entry) = stats.get_mut(&root) {
                                    entry.used_after_spawn = true;
                                    entry.mutated_outside = true;
                                    entry.write_count += 1;
                                }
                            }
                        }
                    } else {
                        scan_expr_spawn_stats(
                            receiver,
                            in_spawn,
                            in_loop,
                            user_mut_methods,
                            already_spawned,
                            stats,
                        );
                    }
                }
                BirCallee::Value(v) => {
                    scan_expr_spawn_stats(
                        v,
                        in_spawn,
                        in_loop,
                        user_mut_methods,
                        already_spawned,
                        stats,
                    );
                }
                _ => {}
            }
            for a in args {
                scan_expr_spawn_stats(
                    a,
                    in_spawn,
                    in_loop,
                    user_mut_methods,
                    already_spawned,
                    stats,
                );
            }
        }
        BirExprKind::MutBorrow(inner) => {
            if let Some(root) = root_expr_local(inner) {
                if in_spawn {
                    if let Some(entry) = stats.get_mut(&root) {
                        entry.mutated_in_spawn = true;
                        entry.write_count += 1;
                    }
                } else if already_spawned.contains(&root) {
                    if let Some(entry) = stats.get_mut(&root) {
                        entry.used_after_spawn = true;
                        entry.mutated_outside = true;
                        entry.write_count += 1;
                    }
                }
            }
            scan_expr_spawn_stats(
                inner,
                in_spawn,
                in_loop,
                user_mut_methods,
                already_spawned,
                stats,
            );
        }
        BirExprKind::Move(e)
        | BirExprKind::Copy(e)
        | BirExprKind::Borrow(e)
        | BirExprKind::Clone { expr: e, .. }
        | BirExprKind::WrapPtr { expr: e, .. }
        | BirExprKind::UnwrapPtr { expr: e, .. }
        | BirExprKind::Unary { operand: e, .. }
        | BirExprKind::Cast { expr: e, .. }
        | BirExprKind::Field { base: e, .. }
        | BirExprKind::Some(e)
        | BirExprKind::Ok(e)
        | BirExprKind::Err(e)
        | BirExprKind::TryPropagate(e)
        | BirExprKind::Await { inner: e }
        | BirExprKind::Raise(e) => {
            scan_expr_spawn_stats(
                e,
                in_spawn,
                in_loop,
                user_mut_methods,
                already_spawned,
                stats,
            );
        }
        BirExprKind::Binary { lhs, rhs, .. }
        | BirExprKind::Index {
            base: lhs,
            index: rhs,
        } => {
            scan_expr_spawn_stats(
                lhs,
                in_spawn,
                in_loop,
                user_mut_methods,
                already_spawned,
                stats,
            );
            scan_expr_spawn_stats(
                rhs,
                in_spawn,
                in_loop,
                user_mut_methods,
                already_spawned,
                stats,
            );
        }
        BirExprKind::StructInit { fields, .. } => {
            for (_, e) in fields {
                scan_expr_spawn_stats(
                    e,
                    in_spawn,
                    in_loop,
                    user_mut_methods,
                    already_spawned,
                    stats,
                );
            }
        }
        BirExprKind::EnumInit { fields, .. } => {
            for (_, e) in fields {
                scan_expr_spawn_stats(
                    e,
                    in_spawn,
                    in_loop,
                    user_mut_methods,
                    already_spawned,
                    stats,
                );
            }
        }
        BirExprKind::Tuple(es) | BirExprKind::List(es) => {
            for e in es {
                scan_expr_spawn_stats(
                    e,
                    in_spawn,
                    in_loop,
                    user_mut_methods,
                    already_spawned,
                    stats,
                );
            }
        }
        BirExprKind::Dict(entries) => {
            for (k, v) in entries {
                scan_expr_spawn_stats(
                    k,
                    in_spawn,
                    in_loop,
                    user_mut_methods,
                    already_spawned,
                    stats,
                );
                scan_expr_spawn_stats(
                    v,
                    in_spawn,
                    in_loop,
                    user_mut_methods,
                    already_spawned,
                    stats,
                );
            }
        }
        BirExprKind::Format { parts } => {
            for p in parts {
                if let BirFormatPart::Expr { expr: e, .. } = p {
                    scan_expr_spawn_stats(
                        e,
                        in_spawn,
                        in_loop,
                        user_mut_methods,
                        already_spawned,
                        stats,
                    );
                }
            }
        }
        BirExprKind::Range { start, end, .. } => {
            if let Some(s) = start {
                scan_expr_spawn_stats(
                    s,
                    in_spawn,
                    in_loop,
                    user_mut_methods,
                    already_spawned,
                    stats,
                );
            }
            if let Some(e) = end {
                scan_expr_spawn_stats(
                    e,
                    in_spawn,
                    in_loop,
                    user_mut_methods,
                    already_spawned,
                    stats,
                );
            }
        }
        BirExprKind::IfExpr {
            cond,
            then_expr,
            else_expr,
        } => {
            scan_expr_spawn_stats(
                cond,
                in_spawn,
                in_loop,
                user_mut_methods,
                already_spawned,
                stats,
            );
            scan_expr_spawn_stats(
                then_expr,
                in_spawn,
                in_loop,
                user_mut_methods,
                already_spawned,
                stats,
            );
            scan_expr_spawn_stats(
                else_expr,
                in_spawn,
                in_loop,
                user_mut_methods,
                already_spawned,
                stats,
            );
        }
        BirExprKind::Block { stmts, tail } | BirExprKind::UnsafeBlock { body: stmts, tail } => {
            collect_spawn_stats(
                stmts,
                in_spawn,
                in_loop,
                user_mut_methods,
                already_spawned,
                stats,
            );
            if let Some(t) = tail {
                scan_expr_spawn_stats(
                    t,
                    in_spawn,
                    in_loop,
                    user_mut_methods,
                    already_spawned,
                    stats,
                );
            }
        }
        BirExprKind::Closure { body, .. } => {
            scan_expr_spawn_stats(
                body,
                in_spawn,
                in_loop,
                user_mut_methods,
                already_spawned,
                stats,
            );
        }
        BirExprKind::Lit(_) | BirExprKind::ExternalPath(_) | BirExprKind::InlineRust { .. } => {}
    }
}

fn local_has_explicit_wrap(stmts: &[BirStmt], target: LocalId) -> bool {
    for stmt in stmts {
        match &stmt.kind {
            BirStmtKind::Let { local, value } if *local == target => {
                if matches!(
                    value.kind,
                    BirExprKind::WrapPtr {
                        implicit: false,
                        ..
                    }
                ) {
                    return true;
                }
            }
            BirStmtKind::If {
                then_body,
                else_body,
                ..
            } => {
                if local_has_explicit_wrap(then_body, target)
                    || local_has_explicit_wrap(else_body, target)
                {
                    return true;
                }
            }
            BirStmtKind::While { body, .. }
            | BirStmtKind::For { body, .. }
            | BirStmtKind::WithScope { body, .. }
            | BirStmtKind::Spawn { body, .. }
            | BirStmtKind::UnsafeBlock { body } => {
                if local_has_explicit_wrap(body, target) {
                    return true;
                }
            }
            BirStmtKind::Match { arms, .. }
                if arms
                    .iter()
                    .any(|a| local_has_explicit_wrap(&a.body, target)) =>
            {
                return true;
            }
            _ => {}
        }
    }
    false
}

// ============================================================================
// Phase 2B: Single-Thread Multi-Ownership -> `Rc` / `RcRefCell`
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum SharedFieldSlot {
    Struct(StructId, String),
    Enum(EnumId, String, usize),
}

#[derive(Clone, Debug)]
struct LocalWrapInfo {
    kind: SmartPtrKind,
    inner_ty: BirType,
    is_explicit: bool,
    /// `true` for alias locals (`let a = c;`) that receive an already-wrapped smart-pointer
    /// handle rather than wrapping a fresh value via `WrapPtr`.
    is_alias: bool,
}

#[derive(Default, Debug)]
struct SingleThreadStats {
    store_slots: Vec<SharedFieldSlot>,
    /// `true` if initialized directly to an aggregate/constructor (`StructInit`/`EnumInit`/`List`/`Dict`).
    init_aggregate: bool,
    /// Distinct locals directly bound/assigned from this local (`let a = c;` or `a = c;`).
    direct_aliases: Vec<LocalId>,
    owning_uses: usize,
    total_uses: usize,
    mutated: bool,
}

fn collect_alias_descendants(
    root: LocalId,
    stats: &HashMap<LocalId, SingleThreadStats>,
) -> Vec<LocalId> {
    let mut visited = HashSet::new();
    let mut queue = std::collections::VecDeque::new();
    let mut out = Vec::new();
    visited.insert(root);
    queue.push_back(root);
    while let Some(cur) = queue.pop_front() {
        if let Some(st) = stats.get(&cur) {
            for &alias in &st.direct_aliases {
                if visited.insert(alias) {
                    out.push(alias);
                    queue.push_back(alias);
                }
            }
        }
    }
    out
}

/// Detects single-thread multi-owner graphs (`Rc` / `RcRefCell` + `L0002`), local multi-aliasing
/// of aggregates (`let a = c; let b = c;`), and explicit `shared[T]` locals (upgrading `Rc` ->
/// `RcRefCell` silently when mutated).
pub(crate) fn insert_single_thread_rc(
    module: &mut BirModule,
    config: &OwnershipConfig,
    diags: &mut bag_diag::DiagnosticBag,
) {
    let user_mut_methods: HashSet<String> = module
        .functions
        .iter()
        .filter(|f| fn_mutates_self(f))
        .map(|f| f.name.clone())
        .collect();
    let mut upgraded_slots: HashMap<SharedFieldSlot, (SmartPtrKind, BirType)> = HashMap::new();

    let fn_count = module.functions.len();
    for fidx in 0..fn_count {
        let mut st_stats: HashMap<LocalId, SingleThreadStats> = HashMap::new();
        collect_single_thread_stats(&module.functions[fidx], module, &mut st_stats);

        let mut local_upgrades: HashMap<LocalId, LocalWrapInfo> = HashMap::new();
        let mut preserve_slots: HashSet<SharedFieldSlot> = HashSet::new();
        let func_generics = module.functions[fidx].generics.clone();

        for local in &module.functions[fidx].locals {
            if local_upgrades.contains_key(&local.id) {
                continue;
            }
            // Skip parameters (ownership wrapping is local-allocation driven) and already-Arc locals.
            let is_param = module.functions[fidx]
                .params
                .iter()
                .any(|p| p.local == local.id);
            if is_param {
                continue;
            }
            if matches!(
                local.ptr,
                SmartPtrKind::Arc | SmartPtrKind::ArcMutex | SmartPtrKind::ArcRwLock
            ) {
                continue;
            }

            let stats = st_stats.get(&local.id);

            // Case 1: Explicit `shared[T]` (`SmartPtrKind::Rc` with `implicit: false`).
            if local.ptr == SmartPtrKind::Rc
                && local_has_explicit_wrap(&module.functions[fidx].body, local.id)
            {
                let inner_ty = match &local.ty {
                    BirType::SmartPtr { inner, .. } => inner.as_ref().clone(),
                    other => other.clone(),
                };
                let aliases = collect_alias_descendants(local.id, &st_stats);
                let is_mut = stats.is_some_and(|s| s.mutated)
                    || aliases
                        .iter()
                        .any(|a| st_stats.get(a).is_some_and(|s| s.mutated));
                let kind = if is_mut {
                    SmartPtrKind::RcRefCell
                } else {
                    SmartPtrKind::Rc
                };
                local_upgrades.insert(
                    local.id,
                    LocalWrapInfo {
                        kind,
                        inner_ty: inner_ty.clone(),
                        is_explicit: true,
                        is_alias: false,
                    },
                );
                for alias in aliases {
                    local_upgrades.insert(
                        alias,
                        LocalWrapInfo {
                            kind,
                            inner_ty: inner_ty.clone(),
                            is_explicit: true,
                            is_alias: true,
                        },
                    );
                }
                continue;
            }

            // Skip already-wrapped locals (e.g. explicit `box[T]` / `RcRefCell`).
            if local.ptr != SmartPtrKind::None {
                continue;
            }
            if is_copy_type(&local.ty, module, &func_generics) {
                continue;
            }

            let Some(st) = stats else {
                continue;
            };

            let is_shared_graph = st.store_slots.len() >= 2;
            let is_local_aliased = st.init_aggregate && st.direct_aliases.len() >= 2;
            let is_uncloneable_multi =
                !is_clone_type(&local.ty, module, &func_generics) && st.owning_uses >= 2;

            if is_shared_graph || is_local_aliased || is_uncloneable_multi {
                let aliases = collect_alias_descendants(local.id, &st_stats);
                let any_mutated = st.mutated
                    || aliases
                        .iter()
                        .any(|a| st_stats.get(a).is_some_and(|s| s.mutated));
                let kind = if any_mutated {
                    SmartPtrKind::RcRefCell
                } else {
                    SmartPtrKind::Rc
                };
                local_upgrades.insert(
                    local.id,
                    LocalWrapInfo {
                        kind,
                        inner_ty: local.ty.clone(),
                        is_explicit: false,
                        is_alias: false,
                    },
                );
                for alias in aliases {
                    local_upgrades.insert(
                        alias,
                        LocalWrapInfo {
                            kind,
                            inner_ty: local.ty.clone(),
                            is_explicit: false,
                            is_alias: true,
                        },
                    );
                }
                if is_shared_graph {
                    for slot in &st.store_slots {
                        preserve_slots.insert(slot.clone());
                        upgraded_slots
                            .entry(slot.clone())
                            .and_modify(|(existing, _)| {
                                if kind == SmartPtrKind::RcRefCell {
                                    *existing = SmartPtrKind::RcRefCell;
                                }
                            })
                            .or_insert((kind, local.ty.clone()));
                    }
                }
            }
        }

        if local_upgrades.is_empty() {
            continue;
        }

        let func = &mut module.functions[fidx];
        let mut ordered: Vec<LocalId> = local_upgrades.keys().copied().collect();
        ordered.sort();
        for lid in ordered {
            let info = local_upgrades[&lid].clone();
            if let Some(loc) = func.locals.iter_mut().find(|l| l.id == lid) {
                loc.ty = BirType::smart_ptr(info.kind, info.inner_ty);
                loc.ptr = info.kind;
                if !info.is_explicit && !info.is_alias {
                    emit_lint(
                        Diagnostic::lint(
                            LintKind::ImplicitPointer,
                            format!(
                                "implicit `{}` inserted on `{}` for shared single-thread ownership",
                                info.kind, loc.name
                            ),
                        )
                        .with_primary_label(
                            loc.span,
                            format!("shared owner wrapped in `{}`", info.kind),
                        )
                        .with_help(
                            "annotate with `shared[T]` to opt in explicitly without this lint",
                        ),
                        config,
                        diags,
                    );
                }
            }
        }

        rewrite_stmts_for_wrapped_locals(
            &mut func.body,
            &local_upgrades,
            &preserve_slots,
            &user_mut_methods,
        );
    }

    // Apply upgraded struct/enum field types for shared multi-owner graphs across the module.
    if !upgraded_slots.is_empty() {
        for (slot, (kind, inner_ty)) in &upgraded_slots {
            let wrapped_ty = BirType::smart_ptr(*kind, inner_ty.clone());
            match slot {
                SharedFieldSlot::Struct(sid, fname) => {
                    if let Some(s) = module.structs.iter_mut().find(|s| s.id == *sid) {
                        if let Some(f) = s.fields.iter_mut().find(|f| &f.name == fname) {
                            f.ty = wrapped_ty;
                            f.ptr = *kind;
                        }
                    }
                }
                SharedFieldSlot::Enum(eid, vname, fidx) => {
                    if let Some(e) = module.enums.iter_mut().find(|e| e.id == *eid) {
                        if let Some(v) = e.variants.iter_mut().find(|v| &v.name == vname) {
                            if let Some(f) = v.fields.get_mut(*fidx) {
                                f.ty = wrapped_ty;
                                f.ptr = *kind;
                            }
                        }
                    }
                }
            }
        }

        for func in &mut module.functions {
            rewrite_stmts_for_rc_fields(&mut func.body, &upgraded_slots);
        }
    }
}

fn collect_single_thread_stats(
    func: &BirFn,
    module: &BirModule,
    stats: &mut HashMap<LocalId, SingleThreadStats>,
) {
    // Also track which locals store which shared local inside a struct field (e.g. `h1.d.x = 2`)
    // so mutating through a holder marks the shared local as mutated too!
    let mut holder_to_shared: HashMap<(LocalId, String), LocalId> = HashMap::new();
    scan_stmts_single_thread(&func.body, module, stats, &mut holder_to_shared);
}

fn scan_stmts_single_thread(
    stmts: &[BirStmt],
    module: &BirModule,
    stats: &mut HashMap<LocalId, SingleThreadStats>,
    holder_to_shared: &mut HashMap<(LocalId, String), LocalId>,
) {
    for stmt in stmts {
        match &stmt.kind {
            BirStmtKind::Let { local, value } => {
                match &strip_ownership_wrappers(value).kind {
                    BirExprKind::StructInit { fields, .. } => {
                        stats.entry(*local).or_default().init_aggregate = true;
                        for (fname, fval) in fields {
                            if let BirExprKind::Local(src) = strip_ownership_wrappers(fval).kind {
                                holder_to_shared.insert((*local, fname.clone()), src);
                            }
                        }
                    }
                    BirExprKind::EnumInit { .. } | BirExprKind::List(_) | BirExprKind::Dict(_) => {
                        stats.entry(*local).or_default().init_aggregate = true;
                    }
                    BirExprKind::Local(src) if *src != *local => {
                        let entry = stats.entry(*src).or_default();
                        if !entry.direct_aliases.contains(local) {
                            entry.direct_aliases.push(*local);
                        }
                    }
                    _ => {}
                }
                scan_expr_single_thread(value, true, module, stats);
            }
            BirStmtKind::Assign { target, value } => {
                let root = root_place_local(target);
                // Direct field/index mutation marks `root` as mutated, and if mutating through
                // `holder.shared_field.x = ...`, also marks the shared local!
                if !matches!(target, BirPlace::Local(_)) {
                    stats.entry(root).or_default().mutated = true;
                } else if let BirPlace::Local(dst) = target {
                    if let BirExprKind::Local(src) = strip_ownership_wrappers(value).kind {
                        if src != *dst {
                            let entry = stats.entry(src).or_default();
                            if !entry.direct_aliases.contains(dst) {
                                entry.direct_aliases.push(*dst);
                            }
                        }
                    }
                }
                mark_holder_field_mutation(target, holder_to_shared, stats);
                scan_place_indices_st(target, module, stats);
                scan_expr_single_thread(value, true, module, stats);
            }
            BirStmtKind::AugAssign { target, value, .. } => {
                let root = root_place_local(target);
                stats.entry(root).or_default().mutated = true;
                mark_holder_field_mutation(target, holder_to_shared, stats);
                scan_place_indices_st(target, module, stats);
                scan_expr_single_thread(value, false, module, stats);
            }
            BirStmtKind::Expr(e) => scan_expr_single_thread(e, false, module, stats),
            BirStmtKind::Return(Some(e)) | BirStmtKind::Raise(e) => {
                scan_expr_single_thread(e, true, module, stats);
            }
            BirStmtKind::If {
                cond,
                then_body,
                else_body,
            } => {
                scan_expr_single_thread(cond, false, module, stats);
                scan_stmts_single_thread(then_body, module, stats, holder_to_shared);
                scan_stmts_single_thread(else_body, module, stats, holder_to_shared);
            }
            BirStmtKind::While { cond, body } => {
                scan_expr_single_thread(cond, false, module, stats);
                scan_stmts_single_thread(body, module, stats, holder_to_shared);
            }
            BirStmtKind::For { iter, body, .. } => {
                scan_expr_single_thread(iter, false, module, stats);
                scan_stmts_single_thread(body, module, stats, holder_to_shared);
            }
            BirStmtKind::Match { scrutinee, arms } => {
                scan_expr_single_thread(scrutinee, false, module, stats);
                for arm in arms {
                    if let Some(g) = &arm.guard {
                        scan_expr_single_thread(g, false, module, stats);
                    }
                    scan_stmts_single_thread(&arm.body, module, stats, holder_to_shared);
                }
            }
            BirStmtKind::WithScope { resource, body, .. } => {
                scan_expr_single_thread(resource, false, module, stats);
                scan_stmts_single_thread(body, module, stats, holder_to_shared);
            }
            BirStmtKind::Spawn { body, .. } | BirStmtKind::UnsafeBlock { body } => {
                scan_stmts_single_thread(body, module, stats, holder_to_shared);
            }
            BirStmtKind::Return(None)
            | BirStmtKind::Break
            | BirStmtKind::Continue
            | BirStmtKind::InlineRust { .. } => {}
        }
    }
}

fn mark_holder_field_mutation(
    place: &BirPlace,
    holder_to_shared: &HashMap<(LocalId, String), LocalId>,
    stats: &mut HashMap<LocalId, SingleThreadStats>,
) {
    match place {
        BirPlace::Field { base, field } => {
            if let BirPlace::Local(holder) = base.as_ref() {
                if let Some(&shared_lid) = holder_to_shared.get(&(*holder, field.clone())) {
                    stats.entry(shared_lid).or_default().mutated = true;
                }
            } else {
                mark_holder_field_mutation(base, holder_to_shared, stats);
            }
        }
        BirPlace::Index { base, .. } | BirPlace::Deref(base) => {
            mark_holder_field_mutation(base, holder_to_shared, stats);
        }
        BirPlace::Local(_) => {}
    }
}

fn scan_place_indices_st(
    place: &BirPlace,
    module: &BirModule,
    stats: &mut HashMap<LocalId, SingleThreadStats>,
) {
    match place {
        BirPlace::Local(_) => {}
        BirPlace::Field { base, .. } | BirPlace::Deref(base) => {
            scan_place_indices_st(base, module, stats);
        }
        BirPlace::Index { base, index } => {
            scan_place_indices_st(base, module, stats);
            scan_expr_single_thread(index, false, module, stats);
        }
    }
}

fn scan_expr_single_thread(
    expr: &BirExpr,
    consuming: bool,
    module: &BirModule,
    stats: &mut HashMap<LocalId, SingleThreadStats>,
) {
    match &expr.kind {
        BirExprKind::Local(lid) => {
            let entry = stats.entry(*lid).or_default();
            entry.total_uses += 1;
            if consuming {
                entry.owning_uses += 1;
            }
        }
        BirExprKind::StructInit {
            struct_id, fields, ..
        } => {
            for (fname, fval) in fields {
                if let BirExprKind::Local(lid) = strip_ownership_wrappers(fval).kind {
                    let entry = stats.entry(lid).or_default();
                    entry
                        .store_slots
                        .push(SharedFieldSlot::Struct(*struct_id, fname.clone()));
                }
                scan_expr_single_thread(fval, true, module, stats);
            }
        }
        BirExprKind::EnumInit {
            enum_id,
            variant,
            fields,
            ..
        } => {
            for (idx, (_, fval)) in fields.iter().enumerate() {
                if let BirExprKind::Local(lid) = strip_ownership_wrappers(fval).kind {
                    let entry = stats.entry(lid).or_default();
                    entry
                        .store_slots
                        .push(SharedFieldSlot::Enum(*enum_id, variant.clone(), idx));
                }
                scan_expr_single_thread(fval, true, module, stats);
            }
        }
        BirExprKind::Call { callee, args, .. } => {
            match callee {
                BirCallee::Fn(fid, _) => {
                    if let Some(callee_fn) = module.function(*fid) {
                        for (i, arg) in args.iter().enumerate() {
                            if let Some(p) = callee_fn.params.get(i) {
                                if stmts_mutate_local(&callee_fn.body, p.local) {
                                    if let Some(root) = root_expr_local(arg) {
                                        stats.entry(root).or_default().mutated = true;
                                    }
                                }
                            }
                        }
                    }
                }
                BirCallee::Method { receiver, name } => {
                    let is_mut_method = is_stdlib_mutating_method(name)
                        || resolve_method_fn(module, &receiver.ty, name)
                            .is_some_and(|fid| module.function(fid).is_some_and(fn_mutates_self));
                    if is_mut_method {
                        if let Some(root) = root_expr_local(receiver) {
                            stats.entry(root).or_default().mutated = true;
                        }
                    }
                    scan_expr_single_thread(receiver, false, module, stats);
                }
                BirCallee::Value(v) => scan_expr_single_thread(v, false, module, stats),
                _ => {}
            }
            match callee {
                BirCallee::Builtin(_) => {
                    for a in args {
                        scan_expr_single_thread(a, false, module, stats);
                    }
                }
                BirCallee::External(path) => {
                    let modes = crate::stdlib_external_arg_modes(path, args.len());
                    for (a, mode) in args.iter().zip(modes) {
                        scan_expr_single_thread(
                            a,
                            matches!(mode, BorrowMode::Owned),
                            module,
                            stats,
                        );
                    }
                }
                _ => {
                    for a in args {
                        scan_expr_single_thread(a, true, module, stats);
                    }
                }
            }
        }
        BirExprKind::MutBorrow(inner) => {
            if let Some(root) = root_expr_local(inner) {
                stats.entry(root).or_default().mutated = true;
            }
            scan_expr_single_thread(inner, false, module, stats);
        }
        BirExprKind::Move(e)
        | BirExprKind::Copy(e)
        | BirExprKind::Borrow(e)
        | BirExprKind::Clone { expr: e, .. }
        | BirExprKind::WrapPtr { expr: e, .. }
        | BirExprKind::UnwrapPtr { expr: e, .. }
        | BirExprKind::Unary { operand: e, .. }
        | BirExprKind::Cast { expr: e, .. }
        | BirExprKind::Field { base: e, .. }
        | BirExprKind::Some(e)
        | BirExprKind::Ok(e)
        | BirExprKind::Err(e)
        | BirExprKind::TryPropagate(e)
        | BirExprKind::Await { inner: e }
        | BirExprKind::Raise(e) => {
            let child_consuming = matches!(
                expr.kind,
                BirExprKind::Move(_)
                    | BirExprKind::Some(_)
                    | BirExprKind::Ok(_)
                    | BirExprKind::Err(_)
                    | BirExprKind::Await { .. }
                    | BirExprKind::WrapPtr { .. }
            );
            scan_expr_single_thread(e, child_consuming, module, stats);
        }
        BirExprKind::Binary { lhs, rhs, .. }
        | BirExprKind::Index {
            base: lhs,
            index: rhs,
        } => {
            scan_expr_single_thread(lhs, false, module, stats);
            scan_expr_single_thread(rhs, false, module, stats);
        }
        BirExprKind::Tuple(es) | BirExprKind::List(es) => {
            for e in es {
                scan_expr_single_thread(e, true, module, stats);
            }
        }
        BirExprKind::Dict(entries) => {
            for (k, v) in entries {
                scan_expr_single_thread(k, true, module, stats);
                scan_expr_single_thread(v, true, module, stats);
            }
        }
        BirExprKind::Format { parts } => {
            for p in parts {
                if let BirFormatPart::Expr { expr: e, .. } = p {
                    scan_expr_single_thread(e, false, module, stats);
                }
            }
        }
        BirExprKind::Range { start, end, .. } => {
            if let Some(s) = start {
                scan_expr_single_thread(s, false, module, stats);
            }
            if let Some(e) = end {
                scan_expr_single_thread(e, false, module, stats);
            }
        }
        BirExprKind::IfExpr {
            cond,
            then_expr,
            else_expr,
        } => {
            scan_expr_single_thread(cond, false, module, stats);
            scan_expr_single_thread(then_expr, consuming, module, stats);
            scan_expr_single_thread(else_expr, consuming, module, stats);
        }
        BirExprKind::Block { stmts, tail } | BirExprKind::UnsafeBlock { body: stmts, tail } => {
            let mut empty = HashMap::new();
            scan_stmts_single_thread(stmts, module, stats, &mut empty);
            if let Some(t) = tail {
                scan_expr_single_thread(t, consuming, module, stats);
            }
        }
        BirExprKind::Spawn { body, .. } => {
            let mut empty = HashMap::new();
            scan_stmts_single_thread(body, module, stats, &mut empty);
        }
        BirExprKind::Closure { body, .. } => {
            scan_expr_single_thread(body, false, module, stats);
        }
        BirExprKind::Lit(_) | BirExprKind::ExternalPath(_) | BirExprKind::InlineRust { .. } => {}
    }
}

/// Quick local check used during Phase 2B before Phase 3 finishes: does `func` directly mutate
/// its `self` parameter?
fn fn_mutates_self(func: &BirFn) -> bool {
    let Some(self_param) = func.params.iter().find(|p| p.is_self) else {
        return false;
    };
    stmts_mutate_local(&func.body, self_param.local)
}

fn stmts_mutate_local(stmts: &[BirStmt], target: LocalId) -> bool {
    for stmt in stmts {
        match &stmt.kind {
            BirStmtKind::Assign { target: place, .. }
            | BirStmtKind::AugAssign { target: place, .. } => {
                if root_place_local(place) == target {
                    return true;
                }
            }
            BirStmtKind::Expr(e) | BirStmtKind::Raise(e) => {
                if expr_mutates_local(e, target) {
                    return true;
                }
            }
            BirStmtKind::If {
                then_body,
                else_body,
                ..
            } => {
                if stmts_mutate_local(then_body, target) || stmts_mutate_local(else_body, target) {
                    return true;
                }
            }
            BirStmtKind::While { body, .. }
            | BirStmtKind::For { body, .. }
            | BirStmtKind::WithScope { body, .. }
            | BirStmtKind::Spawn { body, .. }
            | BirStmtKind::UnsafeBlock { body } => {
                if stmts_mutate_local(body, target) {
                    return true;
                }
            }
            BirStmtKind::Match { arms, .. }
                if arms.iter().any(|a| stmts_mutate_local(&a.body, target)) =>
            {
                return true;
            }
            _ => {}
        }
    }
    false
}

fn expr_mutates_local(expr: &BirExpr, target: LocalId) -> bool {
    match &expr.kind {
        BirExprKind::Call {
            callee: BirCallee::Method { receiver, name },
            ..
        } if is_stdlib_mutating_method(name) => root_expr_local(receiver) == Some(target),
        BirExprKind::MutBorrow(inner) => root_expr_local(inner) == Some(target),
        BirExprKind::Block { stmts, tail } | BirExprKind::UnsafeBlock { body: stmts, tail } => {
            stmts_mutate_local(stmts, target)
                || tail.as_ref().is_some_and(|t| expr_mutates_local(t, target))
        }
        _ => false,
    }
}

// ============================================================================
// Shared Rewriters for Wrapped Locals & Upgraded Rc Struct/Enum Fields
// ============================================================================

fn rewrite_stmts_for_wrapped_locals(
    stmts: &mut [BirStmt],
    upgrades: &HashMap<LocalId, LocalWrapInfo>,
    preserve_slots: &HashSet<SharedFieldSlot>,
    user_mut_methods: &HashSet<String>,
) {
    for stmt in stmts {
        match &mut stmt.kind {
            BirStmtKind::Let { local, value } => {
                // If `local` is an alias receiving an already-wrapped smart-pointer handle
                // (`let a = c;`), preserve the handle directly without unwrapping or re-wrapping!
                if let Some(info) = upgrades.get(local) {
                    if info.is_alias {
                        if let BirExprKind::Local(src) = strip_ownership_wrappers(value).kind {
                            if upgrades.contains_key(&src) {
                                let wrapped_ty =
                                    BirType::smart_ptr(info.kind, info.inner_ty.clone());
                                *value =
                                    BirExpr::new(BirExprKind::Local(src), wrapped_ty, value.span);
                                continue;
                            }
                        }
                    }
                }

                // Rewrite any references to OTHER upgraded locals inside `value` first.
                rewrite_expr_for_wrapped_locals(
                    value,
                    upgrades,
                    preserve_slots,
                    user_mut_methods,
                    false,
                );

                if let Some(info) = upgrades.get(local) {
                    let wrapped_ty = BirType::smart_ptr(info.kind, info.inner_ty.clone());
                    let span = value.span;
                    match &mut value.kind {
                        BirExprKind::WrapPtr {
                            kind: existing_kind,
                            ..
                        } => {
                            *existing_kind = info.kind;
                            value.ty = wrapped_ty;
                        }
                        _ => {
                            let old = std::mem::replace(
                                value,
                                BirExpr::new(BirExprKind::Lit(BirLit::Unit), BirType::Unit, span),
                            );
                            *value = BirExpr::new(
                                BirExprKind::WrapPtr {
                                    kind: info.kind,
                                    expr: Box::new(old),
                                    implicit: !info.is_explicit,
                                },
                                wrapped_ty,
                                span,
                            );
                        }
                    }
                }
            }
            BirStmtKind::Assign { target, value } => {
                // Handle alias handle reassignment (`a = c;`) without dereferencing `a` or unwrapping `c`.
                if let BirPlace::Local(dst) = target {
                    if let Some(info) = upgrades.get(dst) {
                        if info.is_alias {
                            if let BirExprKind::Local(src) = strip_ownership_wrappers(value).kind {
                                if upgrades.contains_key(&src) {
                                    let wrapped_ty =
                                        BirType::smart_ptr(info.kind, info.inner_ty.clone());
                                    *value = BirExpr::new(
                                        BirExprKind::Local(src),
                                        wrapped_ty,
                                        value.span,
                                    );
                                    continue;
                                }
                            }
                        }
                    }
                }
                rewrite_place_for_wrapped_locals(
                    target,
                    upgrades,
                    preserve_slots,
                    user_mut_methods,
                );
                rewrite_expr_for_wrapped_locals(
                    value,
                    upgrades,
                    preserve_slots,
                    user_mut_methods,
                    false,
                );
            }
            BirStmtKind::AugAssign { target, value, .. } => {
                rewrite_place_for_wrapped_locals(
                    target,
                    upgrades,
                    preserve_slots,
                    user_mut_methods,
                );
                rewrite_expr_for_wrapped_locals(
                    value,
                    upgrades,
                    preserve_slots,
                    user_mut_methods,
                    false,
                );
            }
            BirStmtKind::Expr(e) | BirStmtKind::Raise(e) => {
                rewrite_expr_for_wrapped_locals(
                    e,
                    upgrades,
                    preserve_slots,
                    user_mut_methods,
                    false,
                );
            }
            BirStmtKind::Return(Some(e)) => {
                rewrite_expr_for_wrapped_locals(
                    e,
                    upgrades,
                    preserve_slots,
                    user_mut_methods,
                    false,
                );
            }
            BirStmtKind::If {
                cond,
                then_body,
                else_body,
            } => {
                rewrite_expr_for_wrapped_locals(
                    cond,
                    upgrades,
                    preserve_slots,
                    user_mut_methods,
                    false,
                );
                rewrite_stmts_for_wrapped_locals(
                    then_body,
                    upgrades,
                    preserve_slots,
                    user_mut_methods,
                );
                rewrite_stmts_for_wrapped_locals(
                    else_body,
                    upgrades,
                    preserve_slots,
                    user_mut_methods,
                );
            }
            BirStmtKind::While { cond, body } => {
                rewrite_expr_for_wrapped_locals(
                    cond,
                    upgrades,
                    preserve_slots,
                    user_mut_methods,
                    false,
                );
                rewrite_stmts_for_wrapped_locals(body, upgrades, preserve_slots, user_mut_methods);
            }
            BirStmtKind::For { iter, body, .. } => {
                rewrite_expr_for_wrapped_locals(
                    iter,
                    upgrades,
                    preserve_slots,
                    user_mut_methods,
                    false,
                );
                rewrite_stmts_for_wrapped_locals(body, upgrades, preserve_slots, user_mut_methods);
            }
            BirStmtKind::Match { scrutinee, arms } => {
                rewrite_expr_for_wrapped_locals(
                    scrutinee,
                    upgrades,
                    preserve_slots,
                    user_mut_methods,
                    false,
                );
                for arm in arms {
                    if let Some(g) = &mut arm.guard {
                        rewrite_expr_for_wrapped_locals(
                            g,
                            upgrades,
                            preserve_slots,
                            user_mut_methods,
                            false,
                        );
                    }
                    rewrite_stmts_for_wrapped_locals(
                        &mut arm.body,
                        upgrades,
                        preserve_slots,
                        user_mut_methods,
                    );
                }
            }
            BirStmtKind::WithScope { resource, body, .. } => {
                rewrite_expr_for_wrapped_locals(
                    resource,
                    upgrades,
                    preserve_slots,
                    user_mut_methods,
                    false,
                );
                rewrite_stmts_for_wrapped_locals(body, upgrades, preserve_slots, user_mut_methods);
            }
            BirStmtKind::Spawn { body, .. } | BirStmtKind::UnsafeBlock { body } => {
                rewrite_stmts_for_wrapped_locals(body, upgrades, preserve_slots, user_mut_methods);
            }
            BirStmtKind::Return(None)
            | BirStmtKind::Break
            | BirStmtKind::Continue
            | BirStmtKind::InlineRust { .. } => {}
        }
    }
}

fn rewrite_place_for_wrapped_locals(
    place: &mut BirPlace,
    upgrades: &HashMap<LocalId, LocalWrapInfo>,
    preserve_slots: &HashSet<SharedFieldSlot>,
    user_mut_methods: &HashSet<String>,
) {
    match place {
        BirPlace::Local(id) => {
            if upgrades.contains_key(id) {
                let inner = BirPlace::Local(*id);
                *place = BirPlace::Deref(Box::new(inner));
            }
        }
        BirPlace::Field { base, .. } => {
            rewrite_place_for_wrapped_locals(base, upgrades, preserve_slots, user_mut_methods);
        }
        BirPlace::Index { base, index } => {
            rewrite_place_for_wrapped_locals(base, upgrades, preserve_slots, user_mut_methods);
            rewrite_expr_for_wrapped_locals(
                index,
                upgrades,
                preserve_slots,
                user_mut_methods,
                false,
            );
        }
        BirPlace::Deref(_) => {}
    }
}

fn rewrite_expr_for_wrapped_locals(
    expr: &mut BirExpr,
    upgrades: &HashMap<LocalId, LocalWrapInfo>,
    preserve_slots: &HashSet<SharedFieldSlot>,
    user_mut_methods: &HashSet<String>,
    mutable_ctx: bool,
) {
    match &mut expr.kind {
        BirExprKind::Local(lid) => {
            if let Some(info) = upgrades.get(lid) {
                let span = expr.span;
                let wrapped_ty = BirType::smart_ptr(info.kind, info.inner_ty.clone());
                let raw_local = BirExpr::new(BirExprKind::Local(*lid), wrapped_ty, span);
                expr.kind = BirExprKind::UnwrapPtr {
                    kind: info.kind,
                    expr: Box::new(raw_local),
                    mutable: mutable_ctx,
                };
                expr.ty = info.inner_ty.clone();
            }
        }
        BirExprKind::UnwrapPtr {
            kind: existing,
            expr: inner,
            ..
        } => {
            if let BirExprKind::Local(lid) = inner.kind {
                if let Some(info) = upgrades.get(&lid) {
                    *existing = info.kind;
                    inner.ty = BirType::smart_ptr(info.kind, info.inner_ty.clone());
                    expr.ty = info.inner_ty.clone();
                }
            }
        }
        BirExprKind::StructInit {
            struct_id, fields, ..
        } => {
            for (fname, fval) in fields {
                let slot = SharedFieldSlot::Struct(*struct_id, fname.clone());
                if preserve_slots.contains(&slot) {
                    if let BirExprKind::Local(lid) = strip_ownership_wrappers(fval).kind {
                        if let Some(info) = upgrades.get(&lid) {
                            fval.kind = BirExprKind::Local(lid);
                            fval.ty = BirType::smart_ptr(info.kind, info.inner_ty.clone());
                            continue;
                        }
                    }
                }
                rewrite_expr_for_wrapped_locals(
                    fval,
                    upgrades,
                    preserve_slots,
                    user_mut_methods,
                    false,
                );
            }
        }
        BirExprKind::EnumInit {
            enum_id,
            variant,
            fields,
            ..
        } => {
            for (idx, (_, fval)) in fields.iter_mut().enumerate() {
                let slot = SharedFieldSlot::Enum(*enum_id, variant.clone(), idx);
                if preserve_slots.contains(&slot) {
                    if let BirExprKind::Local(lid) = strip_ownership_wrappers(fval).kind {
                        if let Some(info) = upgrades.get(&lid) {
                            fval.kind = BirExprKind::Local(lid);
                            fval.ty = BirType::smart_ptr(info.kind, info.inner_ty.clone());
                            continue;
                        }
                    }
                }
                rewrite_expr_for_wrapped_locals(
                    fval,
                    upgrades,
                    preserve_slots,
                    user_mut_methods,
                    false,
                );
            }
        }
        BirExprKind::Call { callee, args, .. } => {
            match callee {
                BirCallee::Method { receiver, name } => {
                    let is_mut = is_stdlib_mutating_method(name) || user_mut_methods.contains(name);
                    rewrite_expr_for_wrapped_locals(
                        receiver,
                        upgrades,
                        preserve_slots,
                        user_mut_methods,
                        is_mut,
                    );
                }
                BirCallee::Value(v) => {
                    rewrite_expr_for_wrapped_locals(
                        v,
                        upgrades,
                        preserve_slots,
                        user_mut_methods,
                        false,
                    );
                }
                _ => {}
            }
            for a in args {
                rewrite_expr_for_wrapped_locals(
                    a,
                    upgrades,
                    preserve_slots,
                    user_mut_methods,
                    false,
                );
            }
        }
        BirExprKind::MutBorrow(e) => {
            rewrite_expr_for_wrapped_locals(e, upgrades, preserve_slots, user_mut_methods, true);
        }
        BirExprKind::Move(e)
        | BirExprKind::Copy(e)
        | BirExprKind::Borrow(e)
        | BirExprKind::Clone { expr: e, .. }
        | BirExprKind::WrapPtr { expr: e, .. }
        | BirExprKind::Unary { operand: e, .. }
        | BirExprKind::Cast { expr: e, .. }
        | BirExprKind::Field { base: e, .. }
        | BirExprKind::Some(e)
        | BirExprKind::Ok(e)
        | BirExprKind::Err(e)
        | BirExprKind::TryPropagate(e)
        | BirExprKind::Await { inner: e }
        | BirExprKind::Raise(e) => {
            rewrite_expr_for_wrapped_locals(
                e,
                upgrades,
                preserve_slots,
                user_mut_methods,
                mutable_ctx,
            );
        }
        BirExprKind::Binary { lhs, rhs, .. }
        | BirExprKind::Index {
            base: lhs,
            index: rhs,
        } => {
            rewrite_expr_for_wrapped_locals(lhs, upgrades, preserve_slots, user_mut_methods, false);
            rewrite_expr_for_wrapped_locals(rhs, upgrades, preserve_slots, user_mut_methods, false);
        }
        BirExprKind::Tuple(es) | BirExprKind::List(es) => {
            for e in es {
                rewrite_expr_for_wrapped_locals(
                    e,
                    upgrades,
                    preserve_slots,
                    user_mut_methods,
                    false,
                );
            }
        }
        BirExprKind::Dict(entries) => {
            for (k, v) in entries {
                rewrite_expr_for_wrapped_locals(
                    k,
                    upgrades,
                    preserve_slots,
                    user_mut_methods,
                    false,
                );
                rewrite_expr_for_wrapped_locals(
                    v,
                    upgrades,
                    preserve_slots,
                    user_mut_methods,
                    false,
                );
            }
        }
        BirExprKind::Format { parts } => {
            for p in parts {
                if let BirFormatPart::Expr { expr: e, .. } = p {
                    rewrite_expr_for_wrapped_locals(
                        e,
                        upgrades,
                        preserve_slots,
                        user_mut_methods,
                        false,
                    );
                }
            }
        }
        BirExprKind::Range { start, end, .. } => {
            if let Some(s) = start {
                rewrite_expr_for_wrapped_locals(
                    s,
                    upgrades,
                    preserve_slots,
                    user_mut_methods,
                    false,
                );
            }
            if let Some(e) = end {
                rewrite_expr_for_wrapped_locals(
                    e,
                    upgrades,
                    preserve_slots,
                    user_mut_methods,
                    false,
                );
            }
        }
        BirExprKind::IfExpr {
            cond,
            then_expr,
            else_expr,
        } => {
            rewrite_expr_for_wrapped_locals(
                cond,
                upgrades,
                preserve_slots,
                user_mut_methods,
                false,
            );
            rewrite_expr_for_wrapped_locals(
                then_expr,
                upgrades,
                preserve_slots,
                user_mut_methods,
                false,
            );
            rewrite_expr_for_wrapped_locals(
                else_expr,
                upgrades,
                preserve_slots,
                user_mut_methods,
                false,
            );
        }
        BirExprKind::Block { stmts, tail } | BirExprKind::UnsafeBlock { body: stmts, tail } => {
            rewrite_stmts_for_wrapped_locals(stmts, upgrades, preserve_slots, user_mut_methods);
            if let Some(t) = tail {
                rewrite_expr_for_wrapped_locals(
                    t,
                    upgrades,
                    preserve_slots,
                    user_mut_methods,
                    false,
                );
            }
        }
        BirExprKind::Spawn { body, .. } => {
            rewrite_stmts_for_wrapped_locals(body, upgrades, preserve_slots, user_mut_methods);
        }
        BirExprKind::Closure { body, .. } => {
            rewrite_expr_for_wrapped_locals(
                body,
                upgrades,
                preserve_slots,
                user_mut_methods,
                false,
            );
        }
        BirExprKind::Lit(_) | BirExprKind::ExternalPath(_) | BirExprKind::InlineRust { .. } => {}
    }
}

fn rewrite_stmts_for_rc_fields(
    stmts: &mut [BirStmt],
    slots: &HashMap<SharedFieldSlot, (SmartPtrKind, BirType)>,
) {
    for stmt in stmts {
        match &mut stmt.kind {
            BirStmtKind::Let { value, .. }
            | BirStmtKind::Assign { value, .. }
            | BirStmtKind::AugAssign { value, .. }
            | BirStmtKind::Expr(value)
            | BirStmtKind::Raise(value) => rewrite_expr_for_rc_fields(value, slots),
            BirStmtKind::Return(Some(e)) => rewrite_expr_for_rc_fields(e, slots),
            BirStmtKind::If {
                cond,
                then_body,
                else_body,
            } => {
                rewrite_expr_for_rc_fields(cond, slots);
                rewrite_stmts_for_rc_fields(then_body, slots);
                rewrite_stmts_for_rc_fields(else_body, slots);
            }
            BirStmtKind::While { cond, body } => {
                rewrite_expr_for_rc_fields(cond, slots);
                rewrite_stmts_for_rc_fields(body, slots);
            }
            BirStmtKind::For { iter, body, .. } => {
                rewrite_expr_for_rc_fields(iter, slots);
                rewrite_stmts_for_rc_fields(body, slots);
            }
            BirStmtKind::Match { scrutinee, arms } => {
                rewrite_expr_for_rc_fields(scrutinee, slots);
                for arm in arms {
                    if let Some(g) = &mut arm.guard {
                        rewrite_expr_for_rc_fields(g, slots);
                    }
                    rewrite_stmts_for_rc_fields(&mut arm.body, slots);
                }
            }
            BirStmtKind::WithScope { resource, body, .. } => {
                rewrite_expr_for_rc_fields(resource, slots);
                rewrite_stmts_for_rc_fields(body, slots);
            }
            BirStmtKind::Spawn { body, .. } | BirStmtKind::UnsafeBlock { body } => {
                rewrite_stmts_for_rc_fields(body, slots);
            }
            BirStmtKind::Return(None)
            | BirStmtKind::Break
            | BirStmtKind::Continue
            | BirStmtKind::InlineRust { .. } => {}
        }
    }
}

fn rewrite_expr_for_rc_fields(
    expr: &mut BirExpr,
    slots: &HashMap<SharedFieldSlot, (SmartPtrKind, BirType)>,
) {
    match &mut expr.kind {
        BirExprKind::StructInit {
            struct_id, fields, ..
        } => {
            for (fname, fval) in fields {
                rewrite_expr_for_rc_fields(fval, slots);
                if let Some((kind, inner_ty)) =
                    slots.get(&SharedFieldSlot::Struct(*struct_id, fname.clone()))
                {
                    if !matches!(fval.ty, BirType::SmartPtr { .. })
                        && !matches!(fval.kind, BirExprKind::WrapPtr { .. })
                    {
                        let span = fval.span;
                        let old = std::mem::replace(
                            fval,
                            BirExpr::new(BirExprKind::Lit(BirLit::Unit), BirType::Unit, span),
                        );
                        *fval = BirExpr::new(
                            BirExprKind::WrapPtr {
                                kind: *kind,
                                expr: Box::new(old),
                                implicit: true,
                            },
                            BirType::smart_ptr(*kind, inner_ty.clone()),
                            span,
                        );
                    }
                }
            }
        }
        BirExprKind::EnumInit {
            enum_id,
            variant,
            fields,
            ..
        } => {
            for (idx, (_, fval)) in fields.iter_mut().enumerate() {
                rewrite_expr_for_rc_fields(fval, slots);
                if let Some((kind, inner_ty)) =
                    slots.get(&SharedFieldSlot::Enum(*enum_id, variant.clone(), idx))
                {
                    if !matches!(fval.ty, BirType::SmartPtr { .. })
                        && !matches!(fval.kind, BirExprKind::WrapPtr { .. })
                    {
                        let span = fval.span;
                        let old = std::mem::replace(
                            fval,
                            BirExpr::new(BirExprKind::Lit(BirLit::Unit), BirType::Unit, span),
                        );
                        *fval = BirExpr::new(
                            BirExprKind::WrapPtr {
                                kind: *kind,
                                expr: Box::new(old),
                                implicit: true,
                            },
                            BirType::smart_ptr(*kind, inner_ty.clone()),
                            span,
                        );
                    }
                }
            }
        }
        BirExprKind::Field { base, field } => {
            rewrite_expr_for_rc_fields(base, slots);
            if let BirType::Struct { id, .. } = peel_type(&base.ty) {
                if let Some((kind, inner_ty)) =
                    slots.get(&SharedFieldSlot::Struct(*id, field.clone()))
                {
                    let span = expr.span;
                    let wrapped_field = BirExpr::new(
                        std::mem::replace(&mut expr.kind, BirExprKind::Lit(BirLit::Unit)),
                        BirType::smart_ptr(*kind, inner_ty.clone()),
                        span,
                    );
                    expr.kind = BirExprKind::UnwrapPtr {
                        kind: *kind,
                        expr: Box::new(wrapped_field),
                        mutable: false,
                    };
                    expr.ty = inner_ty.clone();
                }
            }
        }
        BirExprKind::Move(e)
        | BirExprKind::Copy(e)
        | BirExprKind::Borrow(e)
        | BirExprKind::MutBorrow(e)
        | BirExprKind::Clone { expr: e, .. }
        | BirExprKind::WrapPtr { expr: e, .. }
        | BirExprKind::UnwrapPtr { expr: e, .. }
        | BirExprKind::Unary { operand: e, .. }
        | BirExprKind::Cast { expr: e, .. }
        | BirExprKind::Some(e)
        | BirExprKind::Ok(e)
        | BirExprKind::Err(e)
        | BirExprKind::TryPropagate(e)
        | BirExprKind::Await { inner: e }
        | BirExprKind::Raise(e) => rewrite_expr_for_rc_fields(e, slots),
        BirExprKind::Binary { lhs, rhs, .. }
        | BirExprKind::Index {
            base: lhs,
            index: rhs,
        } => {
            rewrite_expr_for_rc_fields(lhs, slots);
            rewrite_expr_for_rc_fields(rhs, slots);
        }
        BirExprKind::Call { callee, args, .. } => {
            match callee {
                BirCallee::Method { receiver, .. } | BirCallee::Value(receiver) => {
                    rewrite_expr_for_rc_fields(receiver, slots);
                }
                _ => {}
            }
            for a in args {
                rewrite_expr_for_rc_fields(a, slots);
            }
        }
        BirExprKind::Tuple(es) | BirExprKind::List(es) => {
            for e in es {
                rewrite_expr_for_rc_fields(e, slots);
            }
        }
        BirExprKind::Dict(entries) => {
            for (k, v) in entries {
                rewrite_expr_for_rc_fields(k, slots);
                rewrite_expr_for_rc_fields(v, slots);
            }
        }
        BirExprKind::Format { parts } => {
            for p in parts {
                if let BirFormatPart::Expr { expr: e, .. } = p {
                    rewrite_expr_for_rc_fields(e, slots);
                }
            }
        }
        BirExprKind::Range { start, end, .. } => {
            if let Some(s) = start {
                rewrite_expr_for_rc_fields(s, slots);
            }
            if let Some(e) = end {
                rewrite_expr_for_rc_fields(e, slots);
            }
        }
        BirExprKind::IfExpr {
            cond,
            then_expr,
            else_expr,
        } => {
            rewrite_expr_for_rc_fields(cond, slots);
            rewrite_expr_for_rc_fields(then_expr, slots);
            rewrite_expr_for_rc_fields(else_expr, slots);
        }
        BirExprKind::Block { stmts, tail } | BirExprKind::UnsafeBlock { body: stmts, tail } => {
            rewrite_stmts_for_rc_fields(stmts, slots);
            if let Some(t) = tail {
                rewrite_expr_for_rc_fields(t, slots);
            }
        }
        BirExprKind::Spawn { body, .. } => rewrite_stmts_for_rc_fields(body, slots),
        BirExprKind::Closure { body, .. } => rewrite_expr_for_rc_fields(body, slots),
        BirExprKind::Lit(_)
        | BirExprKind::Local(_)
        | BirExprKind::ExternalPath(_)
        | BirExprKind::InlineRust { .. } => {}
    }
}
