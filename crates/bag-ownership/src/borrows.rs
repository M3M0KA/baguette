//! Interprocedural [`BorrowMode`] inference (fixed-point over the call graph) and local
//! mutability (`BirLocal.is_mut`) inference.

use std::collections::{HashMap, HashSet};

use bag_bir::{
    BirBinOp, BirCallee, BirExpr, BirExprKind, BirFn, BirFormatPart, BirModule, BirPlace, BirStmt,
    BirStmtKind, BirType, BorrowMode, FnId, LocalId,
};

use crate::{
    build_fn_param_modes, builtin_arg_mode, is_copy_type, is_interior_mut_ptr, resolve_method_fn,
    root_expr_local, root_place_local, stdlib_external_arg_modes, stdlib_method_arg_modes,
    strip_ownership_wrappers,
};

fn join_mode(a: BorrowMode, b: BorrowMode) -> BorrowMode {
    match (a, b) {
        (BorrowMode::Owned, _) | (_, BorrowMode::Owned) => BorrowMode::Owned,
        (BorrowMode::MutRef, _) | (_, BorrowMode::MutRef) => BorrowMode::MutRef,
        (BorrowMode::SharedRef, BorrowMode::SharedRef) => BorrowMode::SharedRef,
    }
}

/// Phase 3: Computes the minimal [`BorrowMode`] (`SharedRef` < `MutRef` < `Owned`) for every
/// parameter (including `self`) of every function and method in `module` via fixed-point
/// iteration over the call graph.
pub(crate) fn infer_borrow_modes(module: &mut BirModule) {
    // Initialize modes: non-Copy params (and `self`) start at `SharedRef`; Copy non-self params
    // stay `Owned`.
    let mut modes: HashMap<FnId, Vec<BorrowMode>> = HashMap::new();
    let mut fixed_copy: HashMap<FnId, Vec<bool>> = HashMap::new();

    for func in &module.functions {
        let mut fmodes = Vec::with_capacity(func.params.len());
        let mut fcopy = Vec::with_capacity(func.params.len());
        for p in &func.params {
            let force_owned = !p.is_self
                && (func.is_async || is_copy_type(&p.ty, module, &func.generics));
            fcopy.push(force_owned);
            if force_owned {
                fmodes.push(BorrowMode::Owned);
            } else {
                fmodes.push(BorrowMode::SharedRef);
            }
        }
        modes.insert(func.id, fmodes);
        fixed_copy.insert(func.id, fcopy);
    }

    // Monotonic fixed-point loop across the call graph.
    loop {
        let mut changed = false;

        for func in &module.functions {
            let param_idx_by_local: HashMap<LocalId, usize> = func
                .params
                .iter()
                .enumerate()
                .map(|(i, p)| (p.local, i))
                .collect();

            if param_idx_by_local.is_empty() {
                continue;
            }

            let mut observed = modes[&func.id].clone();
            analyze_stmts_for_borrows(
                &func.body,
                func,
                module,
                &modes,
                &param_idx_by_local,
                &mut observed,
            );

            // Enforce Copy non-self params staying `Owned`.
            let fcopy = &fixed_copy[&func.id];
            for (i, is_c) in fcopy.iter().enumerate() {
                if *is_c {
                    observed[i] = BorrowMode::Owned;
                }
            }

            let cur = modes
                .get_mut(&func.id)
                .expect("function borrow modes map must be initialized for every function");
            for i in 0..cur.len() {
                let joined = join_mode(cur[i], observed[i]);
                if joined != cur[i] {
                    cur[i] = joined;
                    changed = true;
                }
            }
        }

        if !changed {
            break;
        }
    }

    // Write inferred `BorrowMode`s back into every `BirFn.params`.
    for func in &mut module.functions {
        if let Some(fmodes) = modes.get(&func.id) {
            for (p, &m) in func.params.iter_mut().zip(fmodes.iter()) {
                p.borrow = m;
            }
        }
    }

    // Synchronize protocol method parameter borrow modes with any implementing methods.
    sync_protocol_borrow_modes(module);
}

fn sync_protocol_borrow_modes(module: &mut BirModule) {
    let mut proto_method_modes: HashMap<(String, String), Vec<BorrowMode>> = HashMap::new();
    for imp in &module.impls {
        let Some(ref proto) = imp.protocol else {
            continue;
        };
        for &fid in &imp.methods {
            if let Some(func) = module.function(fid) {
                let key = (proto.trait_name.clone(), func.name.clone());
                let fmodes: Vec<BorrowMode> = func.params.iter().map(|p| p.borrow).collect();
                proto_method_modes
                    .entry(key)
                    .and_modify(|existing| {
                        for (e, &m) in existing.iter_mut().zip(fmodes.iter()) {
                            *e = join_mode(*e, m);
                        }
                    })
                    .or_insert(fmodes);
            }
        }
    }

    for proto in &mut module.protocols {
        for m in &mut proto.methods {
            if let Some(inferred) = proto_method_modes.get(&(proto.name.clone(), m.name.clone())) {
                for (p, &mode) in m.params.iter_mut().zip(inferred.iter()) {
                    p.borrow = mode;
                }
            }
        }
    }
}

fn record_param_use(
    local: LocalId,
    mode: BorrowMode,
    param_idx: &HashMap<LocalId, usize>,
    observed: &mut [BorrowMode],
) {
    if let Some(&idx) = param_idx.get(&local) {
        observed[idx] = join_mode(observed[idx], mode);
    }
}

fn analyze_stmts_for_borrows(
    stmts: &[BirStmt],
    func: &BirFn,
    module: &BirModule,
    modes: &HashMap<FnId, Vec<BorrowMode>>,
    param_idx: &HashMap<LocalId, usize>,
    observed: &mut [BorrowMode],
) {
    for stmt in stmts {
        match &stmt.kind {
            BirStmtKind::Let { value, .. } => {
                analyze_expr_for_borrows(
                    value,
                    BorrowMode::Owned,
                    func,
                    module,
                    modes,
                    param_idx,
                    observed,
                );
            }
            BirStmtKind::Assign { target, value } => {
                analyze_place_mutation(target, false, func, module, modes, param_idx, observed);
                analyze_expr_for_borrows(
                    value,
                    BorrowMode::Owned,
                    func,
                    module,
                    modes,
                    param_idx,
                    observed,
                );
            }
            BirStmtKind::AugAssign { target, value, .. } => {
                analyze_place_mutation(target, true, func, module, modes, param_idx, observed);
                analyze_expr_for_borrows(
                    value,
                    BorrowMode::SharedRef,
                    func,
                    module,
                    modes,
                    param_idx,
                    observed,
                );
            }
            BirStmtKind::Expr(e) => {
                analyze_expr_for_borrows(
                    e,
                    BorrowMode::SharedRef,
                    func,
                    module,
                    modes,
                    param_idx,
                    observed,
                );
            }
            BirStmtKind::Return(Some(e)) | BirStmtKind::Raise(e) => {
                analyze_expr_for_borrows(
                    e,
                    BorrowMode::Owned,
                    func,
                    module,
                    modes,
                    param_idx,
                    observed,
                );
            }
            BirStmtKind::If {
                cond,
                then_body,
                else_body,
            } => {
                analyze_expr_for_borrows(
                    cond,
                    BorrowMode::SharedRef,
                    func,
                    module,
                    modes,
                    param_idx,
                    observed,
                );
                analyze_stmts_for_borrows(then_body, func, module, modes, param_idx, observed);
                analyze_stmts_for_borrows(else_body, func, module, modes, param_idx, observed);
            }
            BirStmtKind::While { cond, body } => {
                analyze_expr_for_borrows(
                    cond,
                    BorrowMode::SharedRef,
                    func,
                    module,
                    modes,
                    param_idx,
                    observed,
                );
                analyze_stmts_for_borrows(body, func, module, modes, param_idx, observed);
            }
            BirStmtKind::For {
                binding,
                iter,
                body,
                ..
            } => {
                // If `binding` is non-Copy and consumed inside the loop body, iterating by move
                // avoids cloning every element; otherwise `for` borrows `iter` (`SharedRef`).
                let binding_non_copy = func
                    .local(*binding)
                    .is_some_and(|l| !is_copy_type(&l.ty, module, &func.generics));
                let iter_mode = if binding_non_copy && stmts_consume_local(body, *binding, module, modes) {
                    BorrowMode::Owned
                } else {
                    BorrowMode::SharedRef
                };
                analyze_expr_for_borrows(iter, iter_mode, func, module, modes, param_idx, observed);
                analyze_stmts_for_borrows(body, func, module, modes, param_idx, observed);
            }
            BirStmtKind::Match { scrutinee, arms } => {
                let any_arm_consumes = arms.iter().any(|arm| {
                    let mut binds = Vec::new();
                    collect_pattern_bind_locals(&arm.pattern, &mut binds);
                    binds.into_iter().any(|b| {
                        func.local(b)
                            .is_some_and(|l| !is_copy_type(&l.ty, module, &func.generics))
                            && stmts_consume_local(&arm.body, b, module, modes)
                    })
                });
                let scrut_mode = if any_arm_consumes {
                    BorrowMode::Owned
                } else {
                    BorrowMode::SharedRef
                };
                analyze_expr_for_borrows(
                    scrutinee,
                    scrut_mode,
                    func,
                    module,
                    modes,
                    param_idx,
                    observed,
                );
                for arm in arms {
                    if let Some(g) = &arm.guard {
                        analyze_expr_for_borrows(
                            g,
                            BorrowMode::SharedRef,
                            func,
                            module,
                            modes,
                            param_idx,
                            observed,
                        );
                    }
                    analyze_stmts_for_borrows(&arm.body, func, module, modes, param_idx, observed);
                }
            }
            BirStmtKind::WithScope { resource, body, .. } => {
                analyze_expr_for_borrows(
                    resource,
                    BorrowMode::Owned,
                    func,
                    module,
                    modes,
                    param_idx,
                    observed,
                );
                analyze_stmts_for_borrows(body, func, module, modes, param_idx, observed);
            }
            BirStmtKind::Spawn { body, captured } => {
                for &c in captured {
                    record_param_use(c, BorrowMode::Owned, param_idx, observed);
                }
                analyze_stmts_for_borrows(body, func, module, modes, param_idx, observed);
            }
            BirStmtKind::UnsafeBlock { body } => {
                analyze_stmts_for_borrows(body, func, module, modes, param_idx, observed);
            }
            BirStmtKind::InlineRust { code } => {
                // Conservatively keep any param mentioned by name in inline Rust as `Owned`.
                for (i, p) in func.params.iter().enumerate() {
                    if !p.name.is_empty() && code.contains(&p.name) {
                        observed[i] = join_mode(observed[i], BorrowMode::Owned);
                    }
                }
            }
            BirStmtKind::Return(None) | BirStmtKind::Break | BirStmtKind::Continue => {}
        }
    }
}

fn analyze_place_mutation(
    place: &BirPlace,
    is_aug: bool,
    func: &BirFn,
    module: &BirModule,
    modes: &HashMap<FnId, Vec<BorrowMode>>,
    param_idx: &HashMap<LocalId, usize>,
    observed: &mut [BorrowMode],
) {
    let root = root_place_local(place);
    if let Some(&idx) = param_idx.get(&root) {
        let param = &func.params[idx];
        let local_ptr = func
            .local(root)
            .map(|l| l.ptr)
            .unwrap_or(bag_bir::SmartPtrKind::None);
        if is_interior_mut_ptr(local_ptr) {
            observed[idx] = join_mode(observed[idx], BorrowMode::SharedRef);
        } else {
            match place {
                BirPlace::Local(_) => {
                    if param.is_self
                        || (is_aug && !is_copy_type(&param.ty, module, &func.generics))
                    {
                        observed[idx] = join_mode(observed[idx], BorrowMode::MutRef);
                    } else {
                        // Local rebinding of a parameter (`x = new_val`) -> Owned (`mut x: T`).
                        observed[idx] = join_mode(observed[idx], BorrowMode::Owned);
                    }
                }
                BirPlace::Field { .. } | BirPlace::Index { .. } | BirPlace::Deref(_) => {
                    observed[idx] = join_mode(observed[idx], BorrowMode::MutRef);
                }
            }
        }
    }
    analyze_place_indices(place, func, module, modes, param_idx, observed);
}

fn analyze_place_indices(
    place: &BirPlace,
    func: &BirFn,
    module: &BirModule,
    modes: &HashMap<FnId, Vec<BorrowMode>>,
    param_idx: &HashMap<LocalId, usize>,
    observed: &mut [BorrowMode],
) {
    match place {
        BirPlace::Local(_) => {}
        BirPlace::Field { base, .. } | BirPlace::Deref(base) => {
            analyze_place_indices(base, func, module, modes, param_idx, observed);
        }
        BirPlace::Index { base, index } => {
            analyze_place_indices(base, func, module, modes, param_idx, observed);
            analyze_expr_for_borrows(
                index,
                BorrowMode::SharedRef,
                func,
                module,
                modes,
                param_idx,
                observed,
            );
        }
    }
}

fn analyze_expr_for_borrows(
    expr: &BirExpr,
    expected: BorrowMode,
    func: &BirFn,
    module: &BirModule,
    modes: &HashMap<FnId, Vec<BorrowMode>>,
    param_idx: &HashMap<LocalId, usize>,
    observed: &mut [BorrowMode],
) {
    match &expr.kind {
        BirExprKind::Local(lid) => {
            record_param_use(*lid, expected, param_idx, observed);
        }
        BirExprKind::Move(inner) => {
            analyze_expr_for_borrows(
                inner,
                join_mode(expected, BorrowMode::Owned),
                func,
                module,
                modes,
                param_idx,
                observed,
            );
        }
        BirExprKind::Copy(inner) | BirExprKind::Borrow(inner) => {
            analyze_expr_for_borrows(
                inner,
                BorrowMode::SharedRef,
                func,
                module,
                modes,
                param_idx,
                observed,
            );
        }
        BirExprKind::MutBorrow(inner) => {
            analyze_expr_for_borrows(
                inner,
                BorrowMode::MutRef,
                func,
                module,
                modes,
                param_idx,
                observed,
            );
        }
        BirExprKind::Clone { expr: inner, .. } => {
            analyze_expr_for_borrows(
                inner,
                BorrowMode::SharedRef,
                func,
                module,
                modes,
                param_idx,
                observed,
            );
        }
        BirExprKind::WrapPtr { expr: inner, .. }
        | BirExprKind::Some(inner)
        | BirExprKind::Ok(inner)
        | BirExprKind::Err(inner)
        | BirExprKind::Raise(inner) => {
            analyze_expr_for_borrows(
                inner,
                BorrowMode::Owned,
                func,
                module,
                modes,
                param_idx,
                observed,
            );
        }
        BirExprKind::UnwrapPtr {
            kind,
            expr: inner,
            mutable,
        } => {
            let m = if is_interior_mut_ptr(*kind) || !*mutable {
                BorrowMode::SharedRef
            } else {
                BorrowMode::MutRef
            };
            analyze_expr_for_borrows(inner, m, func, module, modes, param_idx, observed);
        }
        BirExprKind::TryPropagate(inner) => {
            analyze_expr_for_borrows(inner, expected, func, module, modes, param_idx, observed);
        }
        BirExprKind::Await { inner } => {
            analyze_expr_for_borrows(
                inner,
                BorrowMode::Owned,
                func,
                module,
                modes,
                param_idx,
                observed,
            );
        }
        BirExprKind::Unary { operand, .. } => {
            let op_mode = if matches!(operand.ty, BirType::TypeParam { .. }) {
                BorrowMode::Owned
            } else {
                BorrowMode::SharedRef
            };
            analyze_expr_for_borrows(operand, op_mode, func, module, modes, param_idx, observed);
        }
        BirExprKind::Binary { op, lhs, rhs } => {
            let is_cmp = matches!(
                op,
                BirBinOp::Eq
                    | BirBinOp::Ne
                    | BirBinOp::Lt
                    | BirBinOp::Le
                    | BirBinOp::Gt
                    | BirBinOp::Ge
                    | BirBinOp::And
                    | BirBinOp::Or
            );
            let lhs_mode = if !is_cmp && matches!(lhs.ty, BirType::TypeParam { .. }) {
                BorrowMode::Owned
            } else {
                BorrowMode::SharedRef
            };
            let rhs_mode = if !is_cmp && matches!(rhs.ty, BirType::TypeParam { .. }) {
                BorrowMode::Owned
            } else {
                BorrowMode::SharedRef
            };
            analyze_expr_for_borrows(lhs, lhs_mode, func, module, modes, param_idx, observed);
            analyze_expr_for_borrows(rhs, rhs_mode, func, module, modes, param_idx, observed);
        }
        BirExprKind::Cast { expr: inner, .. } => {
            analyze_expr_for_borrows(
                inner,
                BorrowMode::SharedRef,
                func,
                module,
                modes,
                param_idx,
                observed,
            );
        }
        BirExprKind::Call { callee, args, .. } => match callee {
            BirCallee::Fn(callee_fid, _) => {
                let callee_modes = modes.get(callee_fid);
                for (i, arg) in args.iter().enumerate() {
                    let m = callee_modes
                        .and_then(|ms| ms.get(i).copied())
                        .unwrap_or(BorrowMode::Owned);
                    analyze_expr_for_borrows(arg, m, func, module, modes, param_idx, observed);
                }
            }
            BirCallee::Method { receiver, name } => {
                if let Some(m_fid) = resolve_method_fn(module, &receiver.ty, name) {
                    let m_modes = modes.get(&m_fid);
                    let recv_m = m_modes
                        .and_then(|ms| ms.first().copied())
                        .unwrap_or(BorrowMode::SharedRef);
                    analyze_expr_for_borrows(
                        receiver, recv_m, func, module, modes, param_idx, observed,
                    );
                    for (i, arg) in args.iter().enumerate() {
                        let am = m_modes
                            .and_then(|ms| ms.get(i + 1).copied())
                            .unwrap_or(BorrowMode::Owned);
                        analyze_expr_for_borrows(arg, am, func, module, modes, param_idx, observed);
                    }
                } else {
                    let (recv_m, arg_ms) = stdlib_method_arg_modes(&receiver.ty, name, args.len());
                    analyze_expr_for_borrows(
                        receiver, recv_m, func, module, modes, param_idx, observed,
                    );
                    for (i, arg) in args.iter().enumerate() {
                        let am = arg_ms.get(i).copied().unwrap_or(BorrowMode::Owned);
                        analyze_expr_for_borrows(arg, am, func, module, modes, param_idx, observed);
                    }
                }
            }
            BirCallee::Builtin(name) => {
                for arg in args {
                    let arg_copy = is_copy_type(&arg.ty, module, &func.generics);
                    let m = builtin_arg_mode(name, arg_copy);
                    analyze_expr_for_borrows(arg, m, func, module, modes, param_idx, observed);
                }
            }
            BirCallee::External(name) => {
                let arg_ms = stdlib_external_arg_modes(name, args.len());
                for (i, arg) in args.iter().enumerate() {
                    let m = arg_ms.get(i).copied().unwrap_or(BorrowMode::Owned);
                    analyze_expr_for_borrows(arg, m, func, module, modes, param_idx, observed);
                }
            }
            BirCallee::Value(callee_val) => {
                analyze_expr_for_borrows(
                    callee_val,
                    BorrowMode::SharedRef,
                    func,
                    module,
                    modes,
                    param_idx,
                    observed,
                );
                for arg in args {
                    analyze_expr_for_borrows(
                        arg,
                        BorrowMode::Owned,
                        func,
                        module,
                        modes,
                        param_idx,
                        observed,
                    );
                }
            }
        },
        BirExprKind::StructInit { fields, .. } => {
            for (_, fval) in fields {
                analyze_expr_for_borrows(
                    fval,
                    BorrowMode::Owned,
                    func,
                    module,
                    modes,
                    param_idx,
                    observed,
                );
            }
        }
        BirExprKind::EnumInit { fields, .. } => {
            for (_, fval) in fields {
                analyze_expr_for_borrows(
                    fval,
                    BorrowMode::Owned,
                    func,
                    module,
                    modes,
                    param_idx,
                    observed,
                );
            }
        }
        BirExprKind::Field { base, .. } => {
            let field_is_copy = is_copy_type(&expr.ty, module, &func.generics);
            let base_mode = match expected {
                BorrowMode::MutRef => BorrowMode::MutRef,
                BorrowMode::Owned if !field_is_copy => BorrowMode::Owned,
                _ => BorrowMode::SharedRef,
            };
            analyze_expr_for_borrows(base, base_mode, func, module, modes, param_idx, observed);
        }
        BirExprKind::Index { base, index } => {
            let base_mode = if expected == BorrowMode::MutRef {
                BorrowMode::MutRef
            } else {
                // Moving out of `Vec[i]` is illegal in Rust even when owned; reads borrow `base`.
                BorrowMode::SharedRef
            };
            analyze_expr_for_borrows(base, base_mode, func, module, modes, param_idx, observed);
            analyze_expr_for_borrows(
                index,
                BorrowMode::SharedRef,
                func,
                module,
                modes,
                param_idx,
                observed,
            );
        }
        BirExprKind::Tuple(elems) | BirExprKind::List(elems) => {
            for e in elems {
                analyze_expr_for_borrows(
                    e,
                    BorrowMode::Owned,
                    func,
                    module,
                    modes,
                    param_idx,
                    observed,
                );
            }
        }
        BirExprKind::Dict(entries) => {
            for (k, v) in entries {
                analyze_expr_for_borrows(
                    k,
                    BorrowMode::Owned,
                    func,
                    module,
                    modes,
                    param_idx,
                    observed,
                );
                analyze_expr_for_borrows(
                    v,
                    BorrowMode::Owned,
                    func,
                    module,
                    modes,
                    param_idx,
                    observed,
                );
            }
        }
        BirExprKind::Format { parts } => {
            for p in parts {
                if let BirFormatPart::Expr { expr: e, .. } = p {
                    analyze_expr_for_borrows(
                        e,
                        BorrowMode::SharedRef,
                        func,
                        module,
                        modes,
                        param_idx,
                        observed,
                    );
                }
            }
        }
        BirExprKind::Range { start, end, .. } => {
            if let Some(s) = start {
                analyze_expr_for_borrows(
                    s,
                    BorrowMode::SharedRef,
                    func,
                    module,
                    modes,
                    param_idx,
                    observed,
                );
            }
            if let Some(e) = end {
                analyze_expr_for_borrows(
                    e,
                    BorrowMode::SharedRef,
                    func,
                    module,
                    modes,
                    param_idx,
                    observed,
                );
            }
        }
        BirExprKind::IfExpr {
            cond,
            then_expr,
            else_expr,
        } => {
            analyze_expr_for_borrows(
                cond,
                BorrowMode::SharedRef,
                func,
                module,
                modes,
                param_idx,
                observed,
            );
            analyze_expr_for_borrows(
                then_expr, expected, func, module, modes, param_idx, observed,
            );
            analyze_expr_for_borrows(
                else_expr, expected, func, module, modes, param_idx, observed,
            );
        }
        BirExprKind::Block { stmts, tail } | BirExprKind::UnsafeBlock { body: stmts, tail } => {
            analyze_stmts_for_borrows(stmts, func, module, modes, param_idx, observed);
            if let Some(t) = tail {
                analyze_expr_for_borrows(t, expected, func, module, modes, param_idx, observed);
            }
        }
        BirExprKind::Spawn { body, captured } => {
            for &c in captured {
                record_param_use(c, BorrowMode::Owned, param_idx, observed);
            }
            analyze_stmts_for_borrows(body, func, module, modes, param_idx, observed);
        }
        BirExprKind::Closure { body, .. } => {
            analyze_expr_for_borrows(
                body,
                BorrowMode::Owned,
                func,
                module,
                modes,
                param_idx,
                observed,
            );
        }
        BirExprKind::ExternalPath(_) => {}
        BirExprKind::InlineRust { code } => {
            for (i, p) in func.params.iter().enumerate() {
                if !p.name.is_empty() && code.contains(&p.name) {
                    observed[i] = join_mode(observed[i], BorrowMode::Owned);
                }
            }
        }
        BirExprKind::Lit(_) => {}
    }
}

fn collect_pattern_bind_locals(pat: &bag_bir::BirPattern, out: &mut Vec<LocalId>) {
    match pat {
        bag_bir::BirPattern::Bind { local, .. } => out.push(*local),
        bag_bir::BirPattern::Tuple(ps) | bag_bir::BirPattern::Or(ps) => {
            for p in ps {
                collect_pattern_bind_locals(p, out);
            }
        }
        bag_bir::BirPattern::Variant { fields, .. } => {
            for (_, p) in fields {
                collect_pattern_bind_locals(p, out);
            }
        }
        bag_bir::BirPattern::Struct { fields, .. } => {
            for (_, p) in fields {
                collect_pattern_bind_locals(p, out);
            }
        }
        bag_bir::BirPattern::Wildcard | bag_bir::BirPattern::Literal(_) => {}
    }
}

fn stmts_consume_local(
    stmts: &[BirStmt],
    target: LocalId,
    module: &BirModule,
    modes: &HashMap<FnId, Vec<BorrowMode>>,
) -> bool {
    for stmt in stmts {
        match &stmt.kind {
            BirStmtKind::Let { value, .. }
            | BirStmtKind::Assign { value, .. }
            | BirStmtKind::Return(Some(value))
            | BirStmtKind::Raise(value) => {
                if expr_consumes_local(value, target, true, module, modes) {
                    return true;
                }
            }
            BirStmtKind::Expr(e) => {
                if expr_consumes_local(e, target, false, module, modes) {
                    return true;
                }
            }
            BirStmtKind::If {
                then_body,
                else_body,
                ..
            } => {
                if stmts_consume_local(then_body, target, module, modes)
                    || stmts_consume_local(else_body, target, module, modes)
                {
                    return true;
                }
            }
            BirStmtKind::While { body, .. }
            | BirStmtKind::For { body, .. }
            | BirStmtKind::WithScope { body, .. }
            | BirStmtKind::Spawn { body, .. }
            | BirStmtKind::UnsafeBlock { body } => {
                if stmts_consume_local(body, target, module, modes) {
                    return true;
                }
            }
            BirStmtKind::Match { arms, .. }
                if arms
                    .iter()
                    .any(|a| stmts_consume_local(&a.body, target, module, modes)) =>
            {
                return true;
            }
            _ => {}
        }
    }
    false
}

fn expr_consumes_local(
    expr: &BirExpr,
    target: LocalId,
    consuming: bool,
    module: &BirModule,
    modes: &HashMap<FnId, Vec<BorrowMode>>,
) -> bool {
    match &expr.kind {
        BirExprKind::Local(id) => consuming && *id == target,
        BirExprKind::Move(e) => expr_consumes_local(e, target, true, module, modes),
        BirExprKind::Copy(_) | BirExprKind::Borrow(_) | BirExprKind::Clone { .. } => false,
        BirExprKind::Call { callee, args, .. } => match callee {
            BirCallee::Fn(fid, _) => {
                let ms = modes.get(fid);
                args.iter().enumerate().any(|(i, a)| {
                    let m = ms.and_then(|v| v.get(i).copied()).unwrap_or(BorrowMode::Owned);
                    m == BorrowMode::Owned && expr_consumes_local(a, target, true, module, modes)
                })
            }
            BirCallee::Method { receiver, name } => {
                if let Some(mfid) = resolve_method_fn(module, &receiver.ty, name) {
                    let ms = modes.get(&mfid);
                    let rm = ms
                        .and_then(|v| v.first().copied())
                        .unwrap_or(BorrowMode::SharedRef);
                    if rm == BorrowMode::Owned
                        && expr_consumes_local(receiver, target, true, module, modes)
                    {
                        return true;
                    }
                    args.iter().enumerate().any(|(i, a)| {
                        let am = ms
                            .and_then(|v| v.get(i + 1).copied())
                            .unwrap_or(BorrowMode::Owned);
                        am == BorrowMode::Owned
                            && expr_consumes_local(a, target, true, module, modes)
                    })
                } else {
                    let (rm, ams) = stdlib_method_arg_modes(&receiver.ty, name, args.len());
                    (rm == BorrowMode::Owned
                        && expr_consumes_local(receiver, target, true, module, modes))
                        || args.iter().enumerate().any(|(i, a)| {
                            ams.get(i).copied().unwrap_or(BorrowMode::Owned) == BorrowMode::Owned
                                && expr_consumes_local(a, target, true, module, modes)
                        })
                }
            }
            BirCallee::External(name) => {
                let ams = stdlib_external_arg_modes(name, args.len());
                args.iter().enumerate().any(|(i, a)| {
                    ams.get(i).copied().unwrap_or(BorrowMode::Owned) == BorrowMode::Owned
                        && expr_consumes_local(a, target, true, module, modes)
                })
            }
            BirCallee::Builtin(_) => false,
            _ => args
                .iter()
                .any(|a| expr_consumes_local(a, target, true, module, modes)),
        },
        BirExprKind::StructInit { fields, .. } => fields
            .iter()
            .any(|(_, e)| expr_consumes_local(e, target, true, module, modes)),
        BirExprKind::EnumInit { fields, .. } => fields
            .iter()
            .any(|(_, e)| expr_consumes_local(e, target, true, module, modes)),
        BirExprKind::Tuple(es) | BirExprKind::List(es) => es
            .iter()
            .any(|e| expr_consumes_local(e, target, true, module, modes)),
        BirExprKind::Dict(entries) => entries.iter().any(|(k, v)| {
            expr_consumes_local(k, target, true, module, modes)
                || expr_consumes_local(v, target, true, module, modes)
        }),
        BirExprKind::Some(e)
        | BirExprKind::Ok(e)
        | BirExprKind::Err(e)
        | BirExprKind::WrapPtr { expr: e, .. }
        | BirExprKind::Raise(e) => expr_consumes_local(e, target, true, module, modes),
        _ => false,
    }
}

// ============================================================================
// Phase 4: Local Mutability (`BirLocal.is_mut`) Inference
// ============================================================================

/// Phase 4: Sets `BirLocal.is_mut = true` iff a local is reassigned, field/index-mutated,
/// `AugAssign`-mutated, or passed by `MutRef` (respecting interior-mutability smart pointers).
pub(crate) fn infer_local_mutability(module: &mut BirModule) {
    let fn_modes = build_fn_param_modes(module);

    // Precompute method lookup table `(receiver_ty_key, method_name) -> FnId` via read-only borrow
    // of `module`, then mutate each function's locals cleanly.
    let mut fn_mutated_sets: Vec<HashSet<LocalId>> = Vec::with_capacity(module.functions.len());

    for func in &module.functions {
        let mut mutated = HashSet::new();
        collect_mutated_locals(&func.body, func, module, &fn_modes, &mut mutated);
        fn_mutated_sets.push(mutated);
    }

    for (func, mutated) in module.functions.iter_mut().zip(fn_mutated_sets) {
        let param_borrows: HashMap<LocalId, BorrowMode> =
            func.params.iter().map(|p| (p.local, p.borrow)).collect();
        for local in &mut func.locals {
            if let Some(&bmode) = param_borrows.get(&local.id) {
                local.is_mut = match bmode {
                    BorrowMode::MutRef => true,
                    BorrowMode::SharedRef => false,
                    BorrowMode::Owned => mutated.contains(&local.id),
                };
            } else {
                local.is_mut = mutated.contains(&local.id);
            }
        }
    }
}

fn mark_mutated_if_direct(local: LocalId, func: &BirFn, mutated: &mut HashSet<LocalId>) {
    let ptr = func
        .local(local)
        .map(|l| l.ptr)
        .unwrap_or(bag_bir::SmartPtrKind::None);
    if !is_interior_mut_ptr(ptr) {
        mutated.insert(local);
    }
}

fn place_derefs_interior_mut(place: &BirPlace, func: &BirFn) -> bool {
    match place {
        BirPlace::Deref(inner) => {
            let root = root_place_local(inner);
            func.local(root)
                .is_some_and(|l| is_interior_mut_ptr(l.ptr))
        }
        BirPlace::Field { base, .. } | BirPlace::Index { base, .. } => {
            place_derefs_interior_mut(base, func)
        }
        BirPlace::Local(_) => false,
    }
}

fn collect_mutated_locals(
    stmts: &[BirStmt],
    func: &BirFn,
    module: &BirModule,
    fn_modes: &HashMap<FnId, Vec<BorrowMode>>,
    mutated: &mut HashSet<LocalId>,
) {
    for stmt in stmts {
        match &stmt.kind {
            BirStmtKind::Let { value, .. } => {
                collect_expr_mutated_locals(value, func, module, fn_modes, mutated);
            }
            BirStmtKind::Assign { target, value } | BirStmtKind::AugAssign { target, value, .. } => {
                if !place_derefs_interior_mut(target, func) {
                    let root = root_place_local(target);
                    // Direct reassignment `x = new_val` always requires `mut x` even for smart ptrs,
                    // whereas interior-mutability `Deref(Local(x))` was excluded above.
                    mutated.insert(root);
                }
                collect_place_index_mutations(target, func, module, fn_modes, mutated);
                collect_expr_mutated_locals(value, func, module, fn_modes, mutated);
            }
            BirStmtKind::Expr(e) | BirStmtKind::Raise(e) => {
                collect_expr_mutated_locals(e, func, module, fn_modes, mutated);
            }
            BirStmtKind::Return(Some(e)) => {
                collect_expr_mutated_locals(e, func, module, fn_modes, mutated);
            }
            BirStmtKind::If {
                cond,
                then_body,
                else_body,
            } => {
                collect_expr_mutated_locals(cond, func, module, fn_modes, mutated);
                collect_mutated_locals(then_body, func, module, fn_modes, mutated);
                collect_mutated_locals(else_body, func, module, fn_modes, mutated);
            }
            BirStmtKind::While { cond, body } => {
                collect_expr_mutated_locals(cond, func, module, fn_modes, mutated);
                collect_mutated_locals(body, func, module, fn_modes, mutated);
            }
            BirStmtKind::For { iter, body, .. } => {
                collect_expr_mutated_locals(iter, func, module, fn_modes, mutated);
                collect_mutated_locals(body, func, module, fn_modes, mutated);
            }
            BirStmtKind::Match { scrutinee, arms } => {
                collect_expr_mutated_locals(scrutinee, func, module, fn_modes, mutated);
                for arm in arms {
                    if let Some(g) = &arm.guard {
                        collect_expr_mutated_locals(g, func, module, fn_modes, mutated);
                    }
                    collect_mutated_locals(&arm.body, func, module, fn_modes, mutated);
                }
            }
            BirStmtKind::WithScope { resource, body, .. } => {
                collect_expr_mutated_locals(resource, func, module, fn_modes, mutated);
                collect_mutated_locals(body, func, module, fn_modes, mutated);
            }
            BirStmtKind::Spawn { body, .. } | BirStmtKind::UnsafeBlock { body } => {
                collect_mutated_locals(body, func, module, fn_modes, mutated);
            }
            BirStmtKind::Return(None)
            | BirStmtKind::Break
            | BirStmtKind::Continue
            | BirStmtKind::InlineRust { .. } => {}
        }
    }
}

fn collect_place_index_mutations(
    place: &BirPlace,
    func: &BirFn,
    module: &BirModule,
    fn_modes: &HashMap<FnId, Vec<BorrowMode>>,
    mutated: &mut HashSet<LocalId>,
) {
    match place {
        BirPlace::Local(_) => {}
        BirPlace::Field { base, .. } | BirPlace::Deref(base) => {
            collect_place_index_mutations(base, func, module, fn_modes, mutated);
        }
        BirPlace::Index { base, index } => {
            collect_place_index_mutations(base, func, module, fn_modes, mutated);
            collect_expr_mutated_locals(index, func, module, fn_modes, mutated);
        }
    }
}

fn collect_expr_mutated_locals(
    expr: &BirExpr,
    func: &BirFn,
    module: &BirModule,
    fn_modes: &HashMap<FnId, Vec<BorrowMode>>,
    mutated: &mut HashSet<LocalId>,
) {
    match &expr.kind {
        BirExprKind::MutBorrow(inner) => {
            if let Some(root) = root_expr_local(inner) {
                mark_mutated_if_direct(root, func, mutated);
            }
            collect_expr_mutated_locals(inner, func, module, fn_modes, mutated);
        }
        BirExprKind::Call { callee, args, .. } => {
            match callee {
                BirCallee::Fn(fid, _) => {
                    let ms = fn_modes.get(fid);
                    for (i, arg) in args.iter().enumerate() {
                        if ms.and_then(|v| v.get(i).copied()) == Some(BorrowMode::MutRef)
                            && !matches!(
                                strip_ownership_wrappers(arg).kind,
                                BirExprKind::UnwrapPtr { kind, .. } if is_interior_mut_ptr(kind)
                            )
                        {
                            if let Some(root) = root_expr_local(arg) {
                                mark_mutated_if_direct(root, func, mutated);
                            }
                        }
                        collect_expr_mutated_locals(arg, func, module, fn_modes, mutated);
                    }
                    return;
                }
                BirCallee::Method { receiver, name } => {
                    let (recv_mode, arg_modes): (BorrowMode, Vec<BorrowMode>) =
                        if let Some(mfid) = resolve_method_fn(module, &receiver.ty, name) {
                            let ms = fn_modes.get(&mfid);
                            let rm = ms
                                .and_then(|v| v.first().copied())
                                .unwrap_or(BorrowMode::SharedRef);
                            let am = ms.map(|v| v[1.min(v.len())..].to_vec()).unwrap_or_default();
                            (rm, am)
                        } else {
                            stdlib_method_arg_modes(&receiver.ty, name, args.len())
                        };

                    if recv_mode == BorrowMode::MutRef
                        && !matches!(
                            strip_ownership_wrappers(receiver).kind,
                            BirExprKind::UnwrapPtr { kind, .. } if is_interior_mut_ptr(kind)
                        )
                    {
                        if let Some(root) = root_expr_local(receiver) {
                            mark_mutated_if_direct(root, func, mutated);
                        }
                    }
                    collect_expr_mutated_locals(receiver, func, module, fn_modes, mutated);

                    for (i, arg) in args.iter().enumerate() {
                        if arg_modes.get(i).copied() == Some(BorrowMode::MutRef) {
                            if let Some(root) = root_expr_local(arg) {
                                mark_mutated_if_direct(root, func, mutated);
                            }
                        }
                        collect_expr_mutated_locals(arg, func, module, fn_modes, mutated);
                    }
                    return;
                }
                BirCallee::Value(v) => {
                    collect_expr_mutated_locals(v, func, module, fn_modes, mutated);
                }
                _ => {}
            }
            for a in args {
                collect_expr_mutated_locals(a, func, module, fn_modes, mutated);
            }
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
            collect_expr_mutated_locals(e, func, module, fn_modes, mutated);
        }
        BirExprKind::Binary { lhs, rhs, .. }
        | BirExprKind::Index {
            base: lhs,
            index: rhs,
        } => {
            collect_expr_mutated_locals(lhs, func, module, fn_modes, mutated);
            collect_expr_mutated_locals(rhs, func, module, fn_modes, mutated);
        }
        BirExprKind::StructInit { fields, .. } => {
            for (_, e) in fields {
                collect_expr_mutated_locals(e, func, module, fn_modes, mutated);
            }
        }
        BirExprKind::EnumInit { fields, .. } => {
            for (_, e) in fields {
                collect_expr_mutated_locals(e, func, module, fn_modes, mutated);
            }
        }
        BirExprKind::Tuple(es) | BirExprKind::List(es) => {
            for e in es {
                collect_expr_mutated_locals(e, func, module, fn_modes, mutated);
            }
        }
        BirExprKind::Dict(entries) => {
            for (k, v) in entries {
                collect_expr_mutated_locals(k, func, module, fn_modes, mutated);
                collect_expr_mutated_locals(v, func, module, fn_modes, mutated);
            }
        }
        BirExprKind::Format { parts } => {
            for p in parts {
                if let BirFormatPart::Expr { expr: e, .. } = p {
                    collect_expr_mutated_locals(e, func, module, fn_modes, mutated);
                }
            }
        }
        BirExprKind::Range { start, end, .. } => {
            if let Some(s) = start {
                collect_expr_mutated_locals(s, func, module, fn_modes, mutated);
            }
            if let Some(e) = end {
                collect_expr_mutated_locals(e, func, module, fn_modes, mutated);
            }
        }
        BirExprKind::IfExpr {
            cond,
            then_expr,
            else_expr,
        } => {
            collect_expr_mutated_locals(cond, func, module, fn_modes, mutated);
            collect_expr_mutated_locals(then_expr, func, module, fn_modes, mutated);
            collect_expr_mutated_locals(else_expr, func, module, fn_modes, mutated);
        }
        BirExprKind::Block { stmts, tail } | BirExprKind::UnsafeBlock { body: stmts, tail } => {
            collect_mutated_locals(stmts, func, module, fn_modes, mutated);
            if let Some(t) = tail {
                collect_expr_mutated_locals(t, func, module, fn_modes, mutated);
            }
        }
        BirExprKind::Spawn { body, .. } => {
            collect_mutated_locals(body, func, module, fn_modes, mutated);
        }
        BirExprKind::Closure { body, .. } => {
            collect_expr_mutated_locals(body, func, module, fn_modes, mutated);
        }
        BirExprKind::Lit(_)
        | BirExprKind::Local(_)
        | BirExprKind::ExternalPath(_)
        | BirExprKind::InlineRust { .. } => {}
    }
}
