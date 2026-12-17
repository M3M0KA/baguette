//! Literal parsing, operator mapping, coercion, and captured-local analysis helpers.

use super::*;

pub(super) fn is_named_variant_field(name: &str) -> bool {
    !name.is_empty() && !name.chars().all(|c| c.is_ascii_digit())
}

/// Coerces an expression to an expected target type when Baguette permits implicit lifting
/// (`T -> T?` via `Some`, or `T -> box[T]` / `shared[T]` via explicit `WrapPtr`).
pub(crate) fn coerce_to_expected(mut expr: BirExpr, expected: &BirType) -> BirExpr {
    let span = expr.span;
    match expected {
        BirType::Option(inner) => {
            if matches!(expr.kind, BirExprKind::Lit(BirLit::None)) {
                expr.ty = expected.clone();
                return expr;
            }
            if !matches!(expr.ty, BirType::Option(_)) {
                let lifted_inner = coerce_to_expected(expr, inner);
                return BirExpr::new(
                    BirExprKind::Some(Box::new(lifted_inner)),
                    expected.clone(),
                    span,
                );
            }
            expr
        }
        BirType::SmartPtr { kind, inner } if *kind != SmartPtrKind::None => {
            if !matches!(expr.ty, BirType::SmartPtr { .. })
                && !matches!(expr.kind, BirExprKind::WrapPtr { .. })
            {
                let coerced_inner = coerce_to_expected(expr, inner);
                return BirExpr::new(
                    BirExprKind::WrapPtr {
                        kind: *kind,
                        expr: Box::new(coerced_inner),
                        implicit: false,
                    },
                    expected.clone(),
                    span,
                );
            }
            expr
        }
        _ => expr,
    }
}

pub(crate) fn lower_literal(arena: &bag_ast::AstArena, lit: Literal, ty: &BirType) -> BirLit {
    match lit {
        Literal::Int(sym) => parse_int_lit(arena.resolve(sym), ty),
        Literal::Float(sym) => parse_float_lit(arena.resolve(sym)),
        Literal::Str(sym) => BirLit::Str(arena.resolve(sym).to_owned()),
        Literal::Char(c) => BirLit::Char(c),
        Literal::Bool(b) => BirLit::Bool(b),
        Literal::None => BirLit::None,
    }
}

pub(super) fn parse_int_lit(raw: &str, ty: &BirType) -> BirLit {
    let suffixes = [
        "isize", "usize", "i128", "u128", "i64", "u64", "i32", "u32", "i16", "u16", "i8", "u8",
    ];
    let mut text = raw.trim();
    let mut explicit_unsigned = false;
    for sfx in suffixes {
        if let Some(stripped) = text.strip_suffix(sfx) {
            if !stripped.is_empty() {
                text = stripped;
                explicit_unsigned = sfx.starts_with('u');
                break;
            }
        }
    }
    let clean: String = text.chars().filter(|&c| c != '_').collect();
    let (negative, digits_str) = if let Some(rest) = clean.strip_prefix('-') {
        (true, rest)
    } else if let Some(rest) = clean.strip_prefix('+') {
        (false, rest)
    } else {
        (false, clean.as_str())
    };
    let (radix, body) = if let Some(rest) = digits_str
        .strip_prefix("0x")
        .or_else(|| digits_str.strip_prefix("0X"))
    {
        (16, rest)
    } else if let Some(rest) = digits_str
        .strip_prefix("0b")
        .or_else(|| digits_str.strip_prefix("0B"))
    {
        (2, rest)
    } else if let Some(rest) = digits_str
        .strip_prefix("0o")
        .or_else(|| digits_str.strip_prefix("0O"))
    {
        (8, rest)
    } else {
        (10, digits_str)
    };

    let is_unsigned = explicit_unsigned
        || matches!(
            ty,
            BirType::U8 | BirType::U16 | BirType::U32 | BirType::U64 | BirType::Usize
        );

    if is_unsigned && !negative {
        let v = u128::from_str_radix(body, radix).unwrap_or(0);
        BirLit::Uint(v)
    } else {
        let mag = i128::from_str_radix(body, radix).unwrap_or(0);
        BirLit::Int(if negative { -mag } else { mag })
    }
}

pub(super) fn parse_float_lit(raw: &str) -> BirLit {
    let mut text = raw.trim();
    for sfx in ["f64", "f32"] {
        if let Some(stripped) = text.strip_suffix(sfx) {
            if !stripped.is_empty() {
                text = stripped;
                break;
            }
        }
    }
    let clean: String = text.chars().filter(|&c| c != '_').collect();
    BirLit::Float(clean.parse::<f64>().unwrap_or(0.0))
}

pub(super) fn peel_ref_or_smart_ptr(mut ty: &BirType) -> &BirType {
    loop {
        match ty {
            BirType::Ref { inner, .. } | BirType::SmartPtr { inner, .. } => ty = inner,
            _ => return ty,
        }
    }
}

pub(super) fn lower_bin_op(op: BinaryOp) -> BirBinOp {
    match op {
        BinaryOp::Add => BirBinOp::Add,
        BinaryOp::Sub => BirBinOp::Sub,
        BinaryOp::Mul => BirBinOp::Mul,
        BinaryOp::Div => BirBinOp::Div,
        BinaryOp::FloorDiv => BirBinOp::FloorDiv,
        BinaryOp::Mod => BirBinOp::Mod,
        BinaryOp::Pow => BirBinOp::Pow,
        BinaryOp::Eq | BinaryOp::Is => BirBinOp::Eq,
        BinaryOp::Ne | BinaryOp::IsNot => BirBinOp::Ne,
        BinaryOp::Lt => BirBinOp::Lt,
        BinaryOp::Le => BirBinOp::Le,
        BinaryOp::Gt => BirBinOp::Gt,
        BinaryOp::Ge => BirBinOp::Ge,
        BinaryOp::And => BirBinOp::And,
        BinaryOp::Or => BirBinOp::Or,
        BinaryOp::BitAnd => BirBinOp::BitAnd,
        BinaryOp::BitOr => BirBinOp::BitOr,
        BinaryOp::BitXor => BirBinOp::BitXor,
        BinaryOp::Shl => BirBinOp::Shl,
        BinaryOp::Shr => BirBinOp::Shr,
        BinaryOp::In | BinaryOp::NotIn => BirBinOp::Eq,
    }
}

pub(super) fn lower_aug_op(op: AugAssignOp) -> BirBinOp {
    match op {
        AugAssignOp::Add => BirBinOp::Add,
        AugAssignOp::Sub => BirBinOp::Sub,
        AugAssignOp::Mul => BirBinOp::Mul,
        AugAssignOp::Div => BirBinOp::Div,
        AugAssignOp::FloorDiv => BirBinOp::FloorDiv,
        AugAssignOp::Mod => BirBinOp::Mod,
        AugAssignOp::Pow => BirBinOp::Pow,
        AugAssignOp::BitAnd => BirBinOp::BitAnd,
        AugAssignOp::BitOr => BirBinOp::BitOr,
        AugAssignOp::BitXor => BirBinOp::BitXor,
        AugAssignOp::Shl => BirBinOp::Shl,
        AugAssignOp::Shr => BirBinOp::Shr,
    }
}

pub(super) fn is_comparison_op(op: BirBinOp) -> bool {
    matches!(
        op,
        BirBinOp::Eq
            | BirBinOp::Ne
            | BirBinOp::Lt
            | BirBinOp::Le
            | BirBinOp::Gt
            | BirBinOp::Ge
            | BirBinOp::And
            | BirBinOp::Or
    )
}

pub(super) fn is_known_builtin(name: &str) -> bool {
    matches!(
        name,
        "print"
            | "println"
            | "len"
            | "range"
            | "str"
            | "int"
            | "float"
            | "bool"
            | "abs"
            | "min"
            | "max"
            | "Some"
            | "Ok"
            | "Err"
            | "box"
            | "shared"
    )
}

/// Collects all `LocalId`s with `id.0 < outer_limit` referenced inside `stmts` (and optional `tail`).
pub(crate) fn collect_captured_locals(
    stmts: &[BirStmt],
    tail: Option<&BirExpr>,
    outer_limit: u32,
) -> Vec<LocalId> {
    let mut set = BTreeSet::new();
    for s in stmts {
        collect_stmt_locals(s, outer_limit, &mut set);
    }
    if let Some(t) = tail {
        collect_expr_locals(t, outer_limit, &mut set);
    }
    set.into_iter().collect()
}

pub(super) fn collect_stmt_locals(stmt: &BirStmt, limit: u32, out: &mut BTreeSet<LocalId>) {
    match &stmt.kind {
        BirStmtKind::Let { value, .. } => collect_expr_locals(value, limit, out),
        BirStmtKind::Assign { target, value } | BirStmtKind::AugAssign { target, value, .. } => {
            collect_place_locals(target, limit, out);
            collect_expr_locals(value, limit, out);
        }
        BirStmtKind::Expr(e) | BirStmtKind::Raise(e) => collect_expr_locals(e, limit, out),
        BirStmtKind::Return(Some(e)) => collect_expr_locals(e, limit, out),
        BirStmtKind::Return(None)
        | BirStmtKind::Break
        | BirStmtKind::Continue
        | BirStmtKind::InlineRust { .. } => {}
        BirStmtKind::If {
            cond,
            then_body,
            else_body,
        } => {
            collect_expr_locals(cond, limit, out);
            for s in then_body {
                collect_stmt_locals(s, limit, out);
            }
            for s in else_body {
                collect_stmt_locals(s, limit, out);
            }
        }
        BirStmtKind::While { cond, body } => {
            collect_expr_locals(cond, limit, out);
            for s in body {
                collect_stmt_locals(s, limit, out);
            }
        }
        BirStmtKind::For { iter, body, .. } => {
            collect_expr_locals(iter, limit, out);
            for s in body {
                collect_stmt_locals(s, limit, out);
            }
        }
        BirStmtKind::Match { scrutinee, arms } => {
            collect_expr_locals(scrutinee, limit, out);
            for arm in arms {
                if let Some(g) = &arm.guard {
                    collect_expr_locals(g, limit, out);
                }
                for s in &arm.body {
                    collect_stmt_locals(s, limit, out);
                }
            }
        }
        BirStmtKind::WithScope { resource, body, .. } => {
            collect_expr_locals(resource, limit, out);
            for s in body {
                collect_stmt_locals(s, limit, out);
            }
        }
        BirStmtKind::Spawn { body, captured } => {
            for &c in captured {
                if c.0 < limit {
                    out.insert(c);
                }
            }
            for s in body {
                collect_stmt_locals(s, limit, out);
            }
        }
        BirStmtKind::UnsafeBlock { body } => {
            for s in body {
                collect_stmt_locals(s, limit, out);
            }
        }
    }
}

pub(super) fn collect_place_locals(place: &BirPlace, limit: u32, out: &mut BTreeSet<LocalId>) {
    match place {
        BirPlace::Local(id) => {
            if id.0 < limit {
                out.insert(*id);
            }
        }
        BirPlace::Field { base, .. } | BirPlace::Deref(base) => {
            collect_place_locals(base, limit, out);
        }
        BirPlace::Index { base, index } => {
            collect_place_locals(base, limit, out);
            collect_expr_locals(index, limit, out);
        }
    }
}

pub(super) fn substitute_std_type_params(
    ty: &BirType,
    param_names: &[String],
    type_args: &[BirType],
) -> BirType {
    match ty {
        BirType::TypeParam { name, .. } => param_names
            .iter()
            .position(|p| p == name)
            .and_then(|idx| type_args.get(idx))
            .cloned()
            .unwrap_or_else(|| ty.clone()),
        BirType::Option(inner) => {
            BirType::option(substitute_std_type_params(inner, param_names, type_args))
        }
        BirType::Future(inner) => {
            BirType::future(substitute_std_type_params(inner, param_names, type_args))
        }
        BirType::List(inner) => {
            BirType::list(substitute_std_type_params(inner, param_names, type_args))
        }
        BirType::Result { ok, err } => BirType::result(
            substitute_std_type_params(ok, param_names, type_args),
            substitute_std_type_params(err, param_names, type_args),
        ),
        BirType::Dict { key, value } => BirType::dict(
            substitute_std_type_params(key, param_names, type_args),
            substitute_std_type_params(value, param_names, type_args),
        ),
        BirType::Tuple(elems) => BirType::Tuple(
            elems
                .iter()
                .map(|e| substitute_std_type_params(e, param_names, type_args))
                .collect(),
        ),
        BirType::Named { name, type_args: a } => BirType::Named {
            name: name.clone(),
            type_args: a
                .iter()
                .map(|x| substitute_std_type_params(x, param_names, type_args))
                .collect(),
        },
        _ => ty.clone(),
    }
}

pub(super) fn collect_expr_locals(expr: &BirExpr, limit: u32, out: &mut BTreeSet<LocalId>) {
    match &expr.kind {
        BirExprKind::Lit(_) | BirExprKind::InlineRust { .. } | BirExprKind::ExternalPath(_) => {}
        BirExprKind::Local(id) => {
            if id.0 < limit {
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
        | BirExprKind::Raise(e) => collect_expr_locals(e, limit, out),
        BirExprKind::Binary { lhs, rhs, .. }
        | BirExprKind::Index {
            base: lhs,
            index: rhs,
        } => {
            collect_expr_locals(lhs, limit, out);
            collect_expr_locals(rhs, limit, out);
        }
        BirExprKind::Call { callee, args, .. } => {
            match callee {
                BirCallee::Method { receiver, .. } | BirCallee::Value(receiver) => {
                    collect_expr_locals(receiver, limit, out);
                }
                _ => {}
            }
            for a in args {
                collect_expr_locals(a, limit, out);
            }
        }
        BirExprKind::StructInit { fields, .. } => {
            for (_, e) in fields {
                collect_expr_locals(e, limit, out);
            }
        }
        BirExprKind::EnumInit { fields, .. } => {
            for (_, e) in fields {
                collect_expr_locals(e, limit, out);
            }
        }
        BirExprKind::Tuple(elems) | BirExprKind::List(elems) => {
            for e in elems {
                collect_expr_locals(e, limit, out);
            }
        }
        BirExprKind::Dict(entries) => {
            for (k, v) in entries {
                collect_expr_locals(k, limit, out);
                collect_expr_locals(v, limit, out);
            }
        }
        BirExprKind::Format { parts } => {
            for p in parts {
                if let BirFormatPart::Expr { expr: e, .. } = p {
                    collect_expr_locals(e, limit, out);
                }
            }
        }
        BirExprKind::Range { start, end, .. } => {
            if let Some(s) = start {
                collect_expr_locals(s, limit, out);
            }
            if let Some(e) = end {
                collect_expr_locals(e, limit, out);
            }
        }
        BirExprKind::IfExpr {
            cond,
            then_expr,
            else_expr,
        } => {
            collect_expr_locals(cond, limit, out);
            collect_expr_locals(then_expr, limit, out);
            collect_expr_locals(else_expr, limit, out);
        }
        BirExprKind::Block { stmts, tail } | BirExprKind::UnsafeBlock { body: stmts, tail } => {
            for s in stmts {
                collect_stmt_locals(s, limit, out);
            }
            if let Some(t) = tail {
                collect_expr_locals(t, limit, out);
            }
        }
        BirExprKind::Closure { body, .. } => collect_expr_locals(body, limit, out),
        BirExprKind::Spawn { body, captured } => {
            for &c in captured {
                if c.0 < limit {
                    out.insert(c);
                }
            }
            for s in body {
                collect_stmt_locals(s, limit, out);
            }
        }
    }
}
