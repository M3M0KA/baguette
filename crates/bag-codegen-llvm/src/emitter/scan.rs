use super::*;

pub(super) fn scan_module_type_uses(module: &BirModule, types: &mut TypeContext) {
    for c in &module.consts {
        types.record_type_uses(&c.ty);
        scan_expr_types(&c.value, types);
    }
    for s in &module.structs {
        for f in &s.fields {
            types.record_type_uses(&f.ty);
        }
    }
    for e in &module.enums {
        for v in &e.variants {
            for f in &v.fields {
                types.record_type_uses(&f.ty);
            }
        }
    }
    for func in &module.functions {
        types.record_type_uses(&func.ret_ty);
        if let Some(err) = &func.err_ty {
            types.record_type_uses(err);
        }
        for p in &func.params {
            types.record_type_uses(&p.ty);
        }
        for l in &func.locals {
            types.record_type_uses(&l.ty);
        }
        for stmt in &func.body {
            scan_stmt_types(stmt, types);
        }
    }
}

fn scan_stmt_types(stmt: &BirStmt, types: &mut TypeContext) {
    match &stmt.kind {
        BirStmtKind::Let { value, .. }
        | BirStmtKind::Assign { value, .. }
        | BirStmtKind::AugAssign { value, .. }
        | BirStmtKind::Expr(value)
        | BirStmtKind::Raise(value) => scan_expr_types(value, types),
        BirStmtKind::Return(Some(v)) => scan_expr_types(v, types),
        BirStmtKind::Return(None)
        | BirStmtKind::Break
        | BirStmtKind::Continue
        | BirStmtKind::InlineRust { .. } => {}
        BirStmtKind::If {
            cond,
            then_body,
            else_body,
        } => {
            scan_expr_types(cond, types);
            for s in then_body {
                scan_stmt_types(s, types);
            }
            for s in else_body {
                scan_stmt_types(s, types);
            }
        }
        BirStmtKind::While { cond, body } => {
            scan_expr_types(cond, types);
            for s in body {
                scan_stmt_types(s, types);
            }
        }
        BirStmtKind::For { iter, body, .. } => {
            scan_expr_types(iter, types);
            for s in body {
                scan_stmt_types(s, types);
            }
        }
        BirStmtKind::Match { scrutinee, arms } => {
            scan_expr_types(scrutinee, types);
            for arm in arms {
                if let Some(g) = &arm.guard {
                    scan_expr_types(g, types);
                }
                for s in &arm.body {
                    scan_stmt_types(s, types);
                }
            }
        }
        BirStmtKind::WithScope { resource, body, .. } => {
            scan_expr_types(resource, types);
            for s in body {
                scan_stmt_types(s, types);
            }
        }
        BirStmtKind::Spawn { body, .. } | BirStmtKind::UnsafeBlock { body } => {
            for s in body {
                scan_stmt_types(s, types);
            }
        }
    }
}

fn scan_expr_types(expr: &BirExpr, types: &mut TypeContext) {
    types.record_type_uses(&expr.ty);
    match &expr.kind {
        BirExprKind::List(_) => types.needs_list_type = true,
        BirExprKind::Dict(_) => types.needs_dict_type = true,
        _ => {}
    }
    match &expr.kind {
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
        | BirExprKind::Raise(e) => scan_expr_types(e, types),
        BirExprKind::Binary { lhs, rhs, .. }
        | BirExprKind::Index {
            base: lhs,
            index: rhs,
        } => {
            scan_expr_types(lhs, types);
            scan_expr_types(rhs, types);
        }
        BirExprKind::Call { callee, args, .. } => {
            match callee {
                BirCallee::Method { receiver, .. } | BirCallee::Value(receiver) => {
                    scan_expr_types(receiver, types);
                }
                _ => {}
            }
            for a in args {
                scan_expr_types(a, types);
            }
        }
        BirExprKind::StructInit { fields, .. } => {
            for (_, e) in fields {
                scan_expr_types(e, types);
            }
        }
        BirExprKind::EnumInit { fields, .. } => {
            for (_, e) in fields {
                scan_expr_types(e, types);
            }
        }
        BirExprKind::Tuple(es) | BirExprKind::List(es) => {
            for e in es {
                scan_expr_types(e, types);
            }
        }
        BirExprKind::Dict(entries) => {
            for (k, v) in entries {
                scan_expr_types(k, types);
                scan_expr_types(v, types);
            }
        }
        BirExprKind::Format { parts } => {
            for p in parts {
                if let BirFormatPart::Expr { expr: e, .. } = p {
                    scan_expr_types(e, types);
                }
            }
        }
        BirExprKind::Range { start, end, .. } => {
            if let Some(s) = start {
                scan_expr_types(s, types);
            }
            if let Some(e) = end {
                scan_expr_types(e, types);
            }
        }
        BirExprKind::IfExpr {
            cond,
            then_expr,
            else_expr,
        } => {
            scan_expr_types(cond, types);
            scan_expr_types(then_expr, types);
            scan_expr_types(else_expr, types);
        }
        BirExprKind::Block { stmts, tail } | BirExprKind::UnsafeBlock { body: stmts, tail } => {
            for s in stmts {
                scan_stmt_types(s, types);
            }
            if let Some(t) = tail {
                scan_expr_types(t, types);
            }
        }
        BirExprKind::Spawn { body, .. } => {
            for s in body {
                scan_stmt_types(s, types);
            }
        }
        BirExprKind::Closure { body, .. } => scan_expr_types(body, types),
        BirExprKind::Lit(_)
        | BirExprKind::Local(_)
        | BirExprKind::ExternalPath(_)
        | BirExprKind::InlineRust { .. } => {}
    }
}
