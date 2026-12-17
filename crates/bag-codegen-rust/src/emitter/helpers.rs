//! Pure, stateless helpers shared by the emitter submodules.

use super::*;

pub(super) fn binop_prec(op: BirBinOp) -> u8 {
    match op {
        BirBinOp::Or => 2,
        BirBinOp::And => 3,
        BirBinOp::Eq | BirBinOp::Ne | BirBinOp::Lt | BirBinOp::Le | BirBinOp::Gt | BirBinOp::Ge => {
            4
        }
        BirBinOp::BitOr => 5,
        BirBinOp::BitXor => 6,
        BirBinOp::BitAnd => 7,
        BirBinOp::Shl | BirBinOp::Shr => 8,
        BirBinOp::Add | BirBinOp::Sub => 9,
        BirBinOp::Mul | BirBinOp::Div | BirBinOp::FloorDiv | BirBinOp::Mod => 10,
        BirBinOp::Pow => 11,
    }
}

pub(super) fn effective_ptr(ctx: &FnCtx<'_>, id: LocalId) -> SmartPtrKind {
    let p = ctx.local_ptr(id);
    if p.is_wrapped() {
        return p;
    }
    if let Some(BirType::SmartPtr { kind, .. }) = ctx.local_ty(id) {
        return *kind;
    }
    SmartPtrKind::None
}

pub(super) fn peel_type(ty: &BirType) -> &BirType {
    match ty {
        BirType::Ref { inner, .. } | BirType::SmartPtr { inner, .. } => peel_type(inner),
        other => other,
    }
}

pub(super) fn is_len_collection_type(ty: &BirType) -> bool {
    matches!(
        peel_type(ty),
        BirType::Str | BirType::List(_) | BirType::Dict { .. }
    )
}

pub(super) fn is_dict_type(ty: &BirType) -> bool {
    match ty {
        BirType::Dict { .. } => true,
        BirType::Ref { inner, .. } => is_dict_type(inner),
        _ => false,
    }
}

pub(super) fn is_dict_place(place: &BirPlace, ctx: &FnCtx<'_>) -> bool {
    match place {
        BirPlace::Local(id) => ctx.local_ty(*id).is_some_and(is_dict_type),
        _ => false,
    }
}

pub(super) fn is_std_ops_output_trait(name: &str) -> bool {
    matches!(
        name,
        "Add"
            | "Sub"
            | "Mul"
            | "Div"
            | "Rem"
            | "BitAnd"
            | "BitOr"
            | "BitXor"
            | "Shl"
            | "Shr"
            | "Neg"
            | "Not"
            | "std::ops::Add"
            | "std::ops::Sub"
            | "std::ops::Mul"
            | "std::ops::Div"
            | "std::ops::Rem"
            | "std::ops::BitAnd"
            | "std::ops::BitOr"
            | "std::ops::BitXor"
            | "std::ops::Shl"
            | "std::ops::Shr"
            | "std::ops::Neg"
            | "std::ops::Not"
    )
}

pub(super) fn is_borrowed_str(expr: &BirExpr, ctx: &FnCtx<'_>) -> bool {
    match &expr.ty {
        BirType::Ref {
            mode: BorrowMode::SharedRef,
            inner,
        } if **inner == BirType::Str => return true,
        _ => {}
    }
    match &expr.kind {
        BirExprKind::Local(id) => {
            ctx.local_ty(*id) == Some(&BirType::Str)
                && ctx.param_borrow(*id) == Some(BorrowMode::SharedRef)
        }
        BirExprKind::Move(inner) | BirExprKind::Copy(inner) => is_borrowed_str(inner, ctx),
        BirExprKind::Borrow(inner) => inner.ty == BirType::Str,
        _ => false,
    }
}

pub(super) fn expr_local_id(expr: &BirExpr) -> Option<LocalId> {
    match &expr.kind {
        BirExprKind::Local(id) => Some(*id),
        BirExprKind::Move(inner)
        | BirExprKind::Copy(inner)
        | BirExprKind::Borrow(inner)
        | BirExprKind::MutBorrow(inner) => expr_local_id(inner),
        _ => None,
    }
}

pub(super) fn expr_has_control_flow(expr: &BirExpr) -> bool {
    match &expr.kind {
        BirExprKind::TryPropagate(_) | BirExprKind::Await { .. } | BirExprKind::Raise(_) => true,
        BirExprKind::Unary { operand, .. }
        | BirExprKind::Cast { expr: operand, .. }
        | BirExprKind::Field { base: operand, .. }
        | BirExprKind::Move(operand)
        | BirExprKind::Copy(operand)
        | BirExprKind::Borrow(operand)
        | BirExprKind::MutBorrow(operand)
        | BirExprKind::Clone { expr: operand, .. }
        | BirExprKind::WrapPtr { expr: operand, .. }
        | BirExprKind::UnwrapPtr { expr: operand, .. }
        | BirExprKind::Some(operand)
        | BirExprKind::Ok(operand)
        | BirExprKind::Err(operand) => expr_has_control_flow(operand),
        BirExprKind::Binary { lhs, rhs, .. }
        | BirExprKind::Index {
            base: lhs,
            index: rhs,
        } => expr_has_control_flow(lhs) || expr_has_control_flow(rhs),
        BirExprKind::Call { callee, args, .. } => {
            let callee_cf = match callee {
                BirCallee::Method { receiver, .. } | BirCallee::Value(receiver) => {
                    expr_has_control_flow(receiver)
                }
                _ => false,
            };
            callee_cf || args.iter().any(expr_has_control_flow)
        }
        BirExprKind::StructInit { fields, .. } => {
            fields.iter().any(|(_, e)| expr_has_control_flow(e))
        }
        BirExprKind::EnumInit { fields, .. } => {
            fields.iter().any(|(_, e)| expr_has_control_flow(e))
        }
        BirExprKind::Tuple(es) | BirExprKind::List(es) => es.iter().any(expr_has_control_flow),
        BirExprKind::Dict(pairs) => pairs
            .iter()
            .any(|(k, v)| expr_has_control_flow(k) || expr_has_control_flow(v)),
        BirExprKind::Format { parts } => parts.iter().any(|p| match p {
            BirFormatPart::Literal(_) => false,
            BirFormatPart::Expr { expr, .. } => expr_has_control_flow(expr),
        }),
        BirExprKind::Range { start, end, .. } => {
            start.as_deref().is_some_and(expr_has_control_flow)
                || end.as_deref().is_some_and(expr_has_control_flow)
        }
        BirExprKind::IfExpr {
            cond,
            then_expr,
            else_expr,
        } => {
            expr_has_control_flow(cond)
                || expr_has_control_flow(then_expr)
                || expr_has_control_flow(else_expr)
        }
        BirExprKind::Block { .. } | BirExprKind::Spawn { .. } | BirExprKind::UnsafeBlock { .. } => {
            true
        }
        BirExprKind::Closure { .. } => true,
        BirExprKind::Lit(_)
        | BirExprKind::Local(_)
        | BirExprKind::ExternalPath(_)
        | BirExprKind::InlineRust { .. } => false,
    }
}

pub(super) fn contains_future_type(ty: &BirType) -> bool {
    match ty {
        BirType::Future(_) => true,
        BirType::Option(inner)
        | BirType::List(inner)
        | BirType::SmartPtr { inner, .. }
        | BirType::Ref { inner, .. } => contains_future_type(inner),
        BirType::Result { ok, err } => contains_future_type(ok) || contains_future_type(err),
        BirType::Dict { key, value } => contains_future_type(key) || contains_future_type(value),
        BirType::Tuple(elems) => elems.iter().any(contains_future_type),
        BirType::Struct { type_args, .. }
        | BirType::Enum { type_args, .. }
        | BirType::Named { type_args, .. } => type_args.iter().any(contains_future_type),
        _ => false,
    }
}

pub(super) fn stmts_have_direct_return_or_raise(stmts: &[BirStmt]) -> bool {
    stmts.iter().any(|s| match &s.kind {
        BirStmtKind::Return(_) | BirStmtKind::Raise(_) => true,
        BirStmtKind::If {
            then_body,
            else_body,
            ..
        } => {
            stmts_have_direct_return_or_raise(then_body)
                || stmts_have_direct_return_or_raise(else_body)
        }
        BirStmtKind::While { body, .. }
        | BirStmtKind::For { body, .. }
        | BirStmtKind::WithScope { body, .. }
        | BirStmtKind::UnsafeBlock { body } => stmts_have_direct_return_or_raise(body),
        BirStmtKind::Match { arms, .. } => arms
            .iter()
            .any(|a| stmts_have_direct_return_or_raise(&a.body)),
        _ => false,
    })
}

pub(super) fn sanitize_ident(name: &str) -> String {
    match name {
        "as" | "async" | "await" | "break" | "const" | "continue" | "dyn" | "else" | "enum"
        | "extern" | "false" | "fn" | "for" | "if" | "impl" | "in" | "let" | "loop" | "match"
        | "mod" | "move" | "mut" | "pub" | "ref" | "return" | "static" | "struct" | "trait"
        | "true" | "type" | "unsafe" | "use" | "where" | "while" | "abstract" | "become"
        | "box" | "do" | "final" | "macro" | "override" | "priv" | "try" | "typeof" | "unsized"
        | "virtual" | "yield" => format!("r#{name}"),
        "self" | "Self" | "super" | "crate" => format!("{name}_"),
        _ => name.to_owned(),
    }
}
