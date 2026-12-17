use super::*;

/// Binding strength of prefix operators (`&`, `&mut`, `*`, `-`, `!`) and the `as` boundary.
const PREFIX_PREC: u8 = 12;

impl Emitter<'_> {
    /// `min_prec`: 0 = top-level (no parens needed), >0 = inside binary/unary/postfix.
    pub(super) fn emit_expr(&mut self, expr: &BirExpr, ctx: &FnCtx<'_>, min_prec: u8) {
        self.record_span(expr.span);
        match &expr.kind {
            BirExprKind::Lit(lit) => self.emit_lit(lit, false),
            BirExprKind::Local(id) => self.write(&ctx.local_name(*id)),
            BirExprKind::Move(inner) | BirExprKind::Copy(inner) => {
                self.emit_expr(inner, ctx, min_prec);
            }
            BirExprKind::Borrow(inner) => {
                if let BirExprKind::Lit(BirLit::Str(s)) = &inner.kind {
                    self.emit_str_lit(s);
                } else {
                    self.emit_prefixed("&", inner, ctx, min_prec);
                }
            }
            BirExprKind::MutBorrow(inner) => self.emit_prefixed("&mut ", inner, ctx, min_prec),
            BirExprKind::Clone { expr: inner, .. } => {
                self.emit_receiver(inner, ctx);
                self.write(".clone()");
            }
            BirExprKind::WrapPtr {
                kind, expr: inner, ..
            } => self.emit_wrap_ptr(*kind, inner, ctx, min_prec),
            BirExprKind::UnwrapPtr {
                kind,
                expr: inner,
                mutable,
            } => self.emit_unwrap_ptr(
                *kind,
                inner,
                *mutable,
                expr.ty.is_copy_primitive(),
                ctx,
                min_prec,
            ),
            BirExprKind::Unary { op, operand } => {
                let prefix = match op {
                    BirUnaryOp::Neg => "-",
                    BirUnaryOp::Not | BirUnaryOp::BitNot => "!",
                };
                self.emit_prefixed(prefix, operand, ctx, min_prec);
            }
            BirExprKind::Binary { op, lhs, rhs } => {
                self.emit_binary(expr, *op, lhs, rhs, ctx, min_prec);
            }
            BirExprKind::Cast {
                expr: inner,
                target_ty,
            } => self.emit_cast(inner, target_ty, ctx, min_prec),
            BirExprKind::Call {
                callee,
                type_args,
                args,
            } => self.emit_call(callee, type_args, args, ctx),
            BirExprKind::StructInit {
                name,
                type_args,
                fields,
                ..
            } => self.emit_struct_init(name, type_args, fields, ctx),
            BirExprKind::EnumInit {
                enum_name,
                variant,
                type_args,
                fields,
                ..
            } => self.emit_enum_init(enum_name, variant, type_args, fields, ctx),
            BirExprKind::Field { base, field } => {
                self.emit_receiver(base, ctx);
                self.write(".");
                self.write(&sanitize_ident(field));
            }
            BirExprKind::Index { base, index } => self.emit_index(expr, base, index, ctx),
            BirExprKind::Tuple(elems) => {
                self.write("(");
                self.emit_comma_separated(elems, ctx);
                if elems.len() == 1 {
                    self.write(",");
                }
                self.write(")");
            }
            BirExprKind::List(elems) => {
                self.write("vec![");
                self.emit_comma_separated(elems, ctx);
                self.write("]");
            }
            BirExprKind::Dict(entries) => self.emit_dict(entries, ctx),
            BirExprKind::Format { parts } => self.emit_format(parts, ctx),
            BirExprKind::Some(inner) => self.emit_wrapped("Some(", inner, ctx),
            BirExprKind::Ok(inner) => self.emit_wrapped("Result::Ok(", inner, ctx),
            BirExprKind::Err(inner) => self.emit_wrapped("Result::Err(", inner, ctx),
            BirExprKind::TryPropagate(inner) => {
                self.emit_receiver(inner, ctx);
                self.write("?");
            }
            BirExprKind::Await { inner } => {
                self.write("(");
                self.emit_expr(inner, ctx, 0);
                self.write(").await");
            }
            BirExprKind::Raise(inner) => self.emit_raise(inner, ctx),
            BirExprKind::Range {
                start,
                end,
                inclusive,
            } => self.emit_range(start.as_deref(), end.as_deref(), *inclusive, ctx, min_prec),
            BirExprKind::IfExpr {
                cond,
                then_expr,
                else_expr,
            } => {
                self.write("if ");
                self.emit_expr(cond, ctx, 0);
                self.write(" { ");
                self.emit_expr(then_expr, ctx, 0);
                self.write(" } else { ");
                self.emit_expr(else_expr, ctx, 0);
                self.write(" }");
            }
            BirExprKind::Block { stmts, tail } => {
                self.emit_block_expr(expr, stmts, tail.as_deref(), ctx);
            }
            BirExprKind::Spawn { body, captured } => {
                self.emit_spawn_block(body, captured, ctx, false);
            }
            BirExprKind::UnsafeBlock { body, tail } => {
                self.writeln("unsafe {");
                self.emit_block_body(body, tail.as_deref(), ctx);
                self.write_indent();
                self.write("}");
            }
            BirExprKind::Closure {
                params,
                ret_ty,
                body,
                is_move,
            } => self.emit_closure(params, ret_ty, body, *is_move, ctx),
            BirExprKind::ExternalPath(path) => {
                let mapped = self.map_bag_std_path(path);
                self.write(&mapped);
            }
            BirExprKind::InlineRust { code } => self.write(code),
        }
    }

    /// Writes `prefix` followed by `operand`, parenthesised when nested in a tighter context.
    fn emit_prefixed(&mut self, prefix: &str, operand: &BirExpr, ctx: &FnCtx<'_>, min_prec: u8) {
        let need_paren = min_prec > PREFIX_PREC;
        if need_paren {
            self.write("(");
        }
        self.write(prefix);
        self.emit_expr(operand, ctx, PREFIX_PREC + 1);
        if need_paren {
            self.write(")");
        }
    }

    /// Writes `open` (e.g. `Some(`), the inner expression, and a closing `)`.
    fn emit_wrapped(&mut self, open: &str, inner: &BirExpr, ctx: &FnCtx<'_>) {
        self.write(open);
        self.emit_expr(inner, ctx, 0);
        self.write(")");
    }

    fn emit_comma_separated(&mut self, elems: &[BirExpr], ctx: &FnCtx<'_>) {
        for (i, el) in elems.iter().enumerate() {
            if i > 0 {
                self.write(", ");
            }
            self.emit_expr(el, ctx, 0);
        }
    }

    fn emit_wrap_ptr(
        &mut self,
        kind: SmartPtrKind,
        inner: &BirExpr,
        ctx: &FnCtx<'_>,
        min_prec: u8,
    ) {
        let (open, close) = match kind {
            SmartPtrKind::None => return self.emit_expr(inner, ctx, min_prec),
            SmartPtrKind::Box => ("Box::new(", ")"),
            SmartPtrKind::Rc => ("Rc::new(", ")"),
            SmartPtrKind::RcRefCell => ("Rc::new(RefCell::new(", "))"),
            SmartPtrKind::Arc => ("Arc::new(", ")"),
            SmartPtrKind::ArcMutex => ("Arc::new(Mutex::new(", "))"),
            SmartPtrKind::ArcRwLock => ("Arc::new(RwLock::new(", "))"),
        };
        self.write(open);
        self.emit_expr(inner, ctx, 0);
        self.write(close);
    }

    fn emit_unwrap_ptr(
        &mut self,
        kind: SmartPtrKind,
        inner: &BirExpr,
        mutable: bool,
        copy: bool,
        ctx: &FnCtx<'_>,
        min_prec: u8,
    ) {
        match kind {
            SmartPtrKind::None => self.emit_expr(inner, ctx, min_prec),
            SmartPtrKind::Box => self.emit_prefixed("*", inner, ctx, min_prec),
            SmartPtrKind::Rc | SmartPtrKind::Arc => {
                if copy {
                    self.emit_prefixed("*", inner, ctx, min_prec);
                } else {
                    self.emit_receiver(inner, ctx);
                    self.write(".as_ref()");
                }
            }
            SmartPtrKind::RcRefCell => {
                if mutable {
                    self.emit_deref_receiver(inner, ctx, ".borrow_mut()");
                } else if copy {
                    self.emit_deref_receiver(inner, ctx, ".borrow()");
                } else {
                    self.emit_receiver(inner, ctx);
                    self.write(".borrow().clone()");
                }
            }
            SmartPtrKind::ArcMutex => {
                if copy || mutable {
                    self.write("*");
                    self.emit_receiver(inner, ctx);
                    self.write_lock();
                } else {
                    self.emit_receiver(inner, ctx);
                    self.write_lock_clone();
                }
            }
            SmartPtrKind::ArcRwLock => {
                if mutable {
                    self.write("*");
                    self.emit_receiver(inner, ctx);
                    self.write_write_lock();
                } else if copy {
                    self.write("*");
                    self.emit_receiver(inner, ctx);
                    self.write_read_lock();
                } else {
                    self.emit_receiver(inner, ctx);
                    self.write_read_lock_clone();
                }
            }
        }
    }

    /// Writes `*<receiver><accessor>`.
    fn emit_deref_receiver(&mut self, inner: &BirExpr, ctx: &FnCtx<'_>, accessor: &str) {
        self.write("*");
        self.emit_receiver(inner, ctx);
        self.write(accessor);
    }

    fn emit_cast(&mut self, inner: &BirExpr, target_ty: &BirType, ctx: &FnCtx<'_>, min_prec: u8) {
        let need_paren = min_prec > 11;
        if need_paren {
            self.write("(");
        }
        self.emit_expr(inner, ctx, 12);
        self.write(" as ");
        self.emit_type(target_ty);
        if need_paren {
            self.write(")");
        }
    }

    /// Writes `name(lhs, rhs)` with both operands at top-level precedence.
    fn emit_binary_helper_call(
        &mut self,
        name: &str,
        lhs: &BirExpr,
        rhs: &BirExpr,
        ctx: &FnCtx<'_>,
    ) {
        self.write(name);
        self.write("(");
        self.emit_expr(lhs, ctx, 0);
        self.write(", ");
        self.emit_expr(rhs, ctx, 0);
        self.write(")");
    }

    fn emit_binary(
        &mut self,
        expr: &BirExpr,
        op: BirBinOp,
        lhs: &BirExpr,
        rhs: &BirExpr,
        ctx: &FnCtx<'_>,
        min_prec: u8,
    ) {
        if op == BirBinOp::Add && expr.ty == BirType::Str {
            self.write("bag_str_concat(");
            self.emit_as_str_ref(lhs, ctx);
            self.write(", ");
            self.emit_as_str_ref(rhs, ctx);
            self.write(")");
            return;
        }
        if op == BirBinOp::FloorDiv {
            self.emit_floor_div(&expr.ty, lhs, rhs, ctx);
            return;
        }
        if op == BirBinOp::Pow {
            self.emit_pow(&expr.ty, lhs, rhs, ctx);
            return;
        }

        let prec = binop_prec(op);
        let need_paren = prec < min_prec;
        if need_paren {
            self.write("(");
        }
        self.emit_infix(op, lhs, rhs, ctx, prec);
        if need_paren {
            self.write(")");
        }
    }

    fn emit_floor_div(&mut self, ty: &BirType, lhs: &BirExpr, rhs: &BirExpr, ctx: &FnCtx<'_>) {
        match ty {
            BirType::I64 => self.emit_binary_helper_call("bag_floor_div_i64", lhs, rhs, ctx),
            BirType::F32 | BirType::F64 => {
                self.write("(");
                self.emit_expr(lhs, ctx, 10);
                self.write(" / ");
                self.emit_expr(rhs, ctx, 11);
                self.write(").floor()");
            }
            _ => self.emit_binary_helper_call("bag_floor_div_i32", lhs, rhs, ctx),
        }
    }

    fn emit_pow(&mut self, ty: &BirType, lhs: &BirExpr, rhs: &BirExpr, ctx: &FnCtx<'_>) {
        match ty {
            BirType::I64 => self.emit_binary_helper_call("bag_pow_i64", lhs, rhs, ctx),
            BirType::F32 | BirType::F64 => {
                self.emit_receiver(lhs, ctx);
                self.write(".powf(");
                self.emit_expr(rhs, ctx, 0);
                self.write(")");
            }
            _ => self.emit_binary_helper_call("bag_pow_i32", lhs, rhs, ctx),
        }
    }

    /// Emits `lhs <op> rhs`. For comparisons against a borrowed `&str`, a string-literal operand is
    /// emitted as `&str` so `&str == &str` compiles cleanly.
    fn emit_infix(
        &mut self,
        op: BirBinOp,
        lhs: &BirExpr,
        rhs: &BirExpr,
        ctx: &FnCtx<'_>,
        prec: u8,
    ) {
        let is_cmp = matches!(
            op,
            BirBinOp::Eq | BirBinOp::Ne | BirBinOp::Lt | BirBinOp::Le | BirBinOp::Gt | BirBinOp::Ge
        );
        if is_cmp && is_borrowed_str(lhs, ctx) {
            self.emit_expr(lhs, ctx, prec);
            self.write_op(op);
            if let BirExprKind::Lit(BirLit::Str(s)) = &rhs.kind {
                self.emit_str_lit(s);
            } else {
                self.emit_expr(rhs, ctx, prec + 1);
            }
        } else if is_cmp && is_borrowed_str(rhs, ctx) {
            if let BirExprKind::Lit(BirLit::Str(s)) = &lhs.kind {
                self.emit_str_lit(s);
            } else {
                self.emit_expr(lhs, ctx, prec);
            }
            self.write_op(op);
            self.emit_expr(rhs, ctx, prec + 1);
        } else {
            self.emit_expr(lhs, ctx, prec);
            self.write_op(op);
            self.emit_expr(rhs, ctx, prec + 1);
        }
    }

    fn write_op(&mut self, op: BirBinOp) {
        self.write(" ");
        self.write(op.as_str());
        self.write(" ");
    }

    fn emit_struct_init(
        &mut self,
        name: &str,
        type_args: &[BirType],
        fields: &[(String, BirExpr)],
        ctx: &FnCtx<'_>,
    ) {
        self.write(name);
        self.emit_turbofish(type_args);
        self.write(" { ");
        for (i, (fname, fval)) in fields.iter().enumerate() {
            if i > 0 {
                self.write(", ");
            }
            self.write(&sanitize_ident(fname));
            self.write(": ");
            self.emit_expr(fval, ctx, 0);
        }
        self.write(" }");
    }

    fn emit_enum_init(
        &mut self,
        enum_name: &str,
        variant: &str,
        type_args: &[BirType],
        fields: &[(Option<String>, BirExpr)],
        ctx: &FnCtx<'_>,
    ) {
        if !enum_name.is_empty() {
            self.write(enum_name);
            self.emit_turbofish(type_args);
            self.write("::");
        }
        self.write(variant);
        if fields.is_empty() {
            return;
        }
        if fields.iter().all(|(n, _)| n.is_none()) {
            self.write("(");
            for (i, (_, val)) in fields.iter().enumerate() {
                if i > 0 {
                    self.write(", ");
                }
                self.emit_expr(val, ctx, 0);
            }
            self.write(")");
        } else {
            self.write(" { ");
            for (i, (name, val)) in fields.iter().enumerate() {
                if i > 0 {
                    self.write(", ");
                }
                if let Some(n) = name {
                    self.write(&sanitize_ident(n));
                    self.write(": ");
                }
                self.emit_expr(val, ctx, 0);
            }
            self.write(" }");
        }
    }

    fn emit_index(&mut self, expr: &BirExpr, base: &BirExpr, index: &BirExpr, ctx: &FnCtx<'_>) {
        let copy = expr.ty.is_copy_primitive();
        if is_dict_type(&base.ty) {
            if copy {
                self.write("*");
            }
            self.emit_receiver(base, ctx);
            self.write(".get(&");
            self.emit_expr(index, ctx, 13);
            self.write(").expect(\"key not found\")");
            if !copy {
                self.write(".clone()");
            }
        } else {
            self.write(if copy { "*bag_index(&" } else { "bag_index(&" });
            self.emit_expr(base, ctx, 13);
            self.write(", ");
            self.emit_expr(index, ctx, 0);
            self.write(")");
            if !copy {
                self.write(".clone()");
            }
        }
    }

    fn emit_dict(&mut self, entries: &[(BirExpr, BirExpr)], ctx: &FnCtx<'_>) {
        if entries.is_empty() {
            self.write("HashMap::new()");
            return;
        }
        self.write("bag_dict_from([");
        for (i, (k, v)) in entries.iter().enumerate() {
            if i > 0 {
                self.write(", ");
            }
            self.write("(");
            self.emit_expr(k, ctx, 0);
            self.write(", ");
            self.emit_expr(v, ctx, 0);
            self.write(")");
        }
        self.write("])");
    }

    fn emit_format(&mut self, parts: &[BirFormatPart], ctx: &FnCtx<'_>) {
        self.write("format!(\"");
        let mut format_args: Vec<&BirExpr> = Vec::new();
        for part in parts {
            match part {
                BirFormatPart::Literal(lit) => {
                    for ch in lit.chars() {
                        match ch {
                            '{' => self.write("{{"),
                            '}' => self.write("}}"),
                            _ => {
                                let mut esc = String::new();
                                let _ = write!(&mut esc, "{}", ch.escape_default());
                                self.write(&esc);
                            }
                        }
                    }
                }
                BirFormatPart::Expr { expr: e, spec } => {
                    self.write("{");
                    if let Some(sp) = spec {
                        self.write(":");
                        self.write(sp);
                    }
                    self.write("}");
                    format_args.push(e);
                }
            }
        }
        self.write("\"");
        for arg in format_args {
            self.write(", ");
            self.emit_expr(arg, ctx, 0);
        }
        self.write(")");
    }

    fn emit_raise(&mut self, inner: &BirExpr, ctx: &FnCtx<'_>) {
        if ctx.in_async_try {
            self.write("match Result::Err::<std::convert::Infallible, _>(");
            self.emit_expr(inner, ctx, 0);
            self.write(")? {}");
        } else {
            self.write("return Result::Err(");
            self.emit_expr(inner, ctx, 0);
            self.write(")");
        }
    }

    fn emit_range(
        &mut self,
        start: Option<&BirExpr>,
        end: Option<&BirExpr>,
        inclusive: bool,
        ctx: &FnCtx<'_>,
        min_prec: u8,
    ) {
        let need_paren = min_prec > 1;
        if need_paren {
            self.write("(");
        }
        if let Some(s) = start {
            self.emit_expr(s, ctx, 2);
        }
        self.write(if inclusive { "..=" } else { ".." });
        if let Some(e) = end {
            self.emit_expr(e, ctx, 2);
        }
        if need_paren {
            self.write(")");
        }
    }

    /// Emits the statements and optional tail of a `{ ... }` body one indent level deeper. The
    /// opening line must already be written; the caller writes the closing brace.
    pub(super) fn emit_block_body(
        &mut self,
        stmts: &[BirStmt],
        tail: Option<&BirExpr>,
        ctx: &FnCtx<'_>,
    ) {
        self.indent += 1;
        for s in stmts {
            self.emit_stmt(s, ctx);
        }
        if let Some(t) = tail {
            self.write_indent();
            self.emit_expr(t, ctx, 0);
            self.write("\n");
        }
        self.indent -= 1;
    }

    fn emit_block_expr(
        &mut self,
        expr: &BirExpr,
        stmts: &[BirStmt],
        tail: Option<&BirExpr>,
        ctx: &FnCtx<'_>,
    ) {
        if self.try_emit_list_comp_collect(&expr.ty, stmts, tail, ctx) {
            return;
        }
        if !matches!(expr.ty, BirType::Result { .. }) {
            self.writeln("{");
            self.emit_block_body(stmts, tail, ctx);
            self.write_indent();
            self.write("}");
        } else if ctx.func.is_async {
            self.emit_async_try_block(&expr.ty, stmts, tail, ctx);
        } else {
            self.emit_sync_try_block(&expr.ty, stmts, tail, ctx);
        }
    }

    /// Inside an `async fn`, emits Result-typed blocks (e.g. `try:` bodies) as an awaited
    /// `async { ... }` block so `.await` and `?` both work while still borrowing outer locals
    /// without `move`.
    fn emit_async_try_block(
        &mut self,
        ty: &BirType,
        stmts: &[BirStmt],
        tail: Option<&BirExpr>,
        ctx: &FnCtx<'_>,
    ) {
        self.writeln("{");
        self.indent += 1;
        self.write_indent();
        self.write("let __bag_try_res: ");
        self.emit_type(ty);
        self.writeln(" = async {");
        let block_ctx = FnCtx {
            func: ctx.func,
            local_names: ctx.local_names.clone(),
            has_err: true,
            in_async_try: true,
        };
        self.emit_block_body(stmts, tail, &block_ctx);
        self.write_indent();
        self.writeln("}.await;");
        self.write_indent();
        self.writeln("__bag_try_res");
        self.indent -= 1;
        self.write_indent();
        self.write("}");
    }

    /// Emits Result-typed blocks (e.g. `try:` bodies) as an IIFE closure so `?` and
    /// `return Result::Err(...)` exit the block and are caught by an enclosing `match`, while still
    /// borrowing outer locals without `move`.
    fn emit_sync_try_block(
        &mut self,
        ty: &BirType,
        stmts: &[BirStmt],
        tail: Option<&BirExpr>,
        ctx: &FnCtx<'_>,
    ) {
        self.write("(|| -> ");
        self.emit_type(ty);
        self.writeln(" {");
        let block_ctx = FnCtx {
            func: ctx.func,
            local_names: ctx.local_names.clone(),
            has_err: true,
            in_async_try: false,
        };
        self.emit_block_body(stmts, tail, &block_ctx);
        self.write_indent();
        self.write("})()");
    }

    fn emit_closure(
        &mut self,
        params: &[(LocalId, String, BirType)],
        ret_ty: &BirType,
        body: &BirExpr,
        is_move: bool,
        ctx: &FnCtx<'_>,
    ) {
        if is_move {
            self.write("move ");
        }
        self.write("|");
        for (i, (lid, pname, pty)) in params.iter().enumerate() {
            if i > 0 {
                self.write(", ");
            }
            let local_name = ctx.local_name(*lid);
            let display_name = if local_name.starts_with("__tmp_") && !pname.is_empty() {
                sanitize_ident(pname)
            } else {
                local_name
            };
            self.write(&display_name);
            if !matches!(pty, BirType::Opaque(s) if s.is_empty() || s == "_") {
                self.write(": ");
                self.emit_type(pty);
            }
        }
        self.write("|");
        if *ret_ty != BirType::Unit {
            self.write(" -> ");
            self.emit_type(ret_ty);
        }
        let closure_ctx = FnCtx {
            func: ctx.func,
            local_names: ctx.local_names.clone(),
            has_err: matches!(ret_ty, BirType::Result { .. }),
            in_async_try: false,
        };
        self.write(" { ");
        if let BirExprKind::Block { stmts, tail } = &body.kind {
            if !stmts.is_empty() {
                self.write("\n");
                self.emit_block_body(stmts, tail.as_deref(), &closure_ctx);
                self.write_indent();
            } else if let Some(t) = tail {
                self.emit_expr(t, &closure_ctx, 0);
                self.write(" ");
            }
        } else {
            self.emit_expr(body, &closure_ctx, 0);
            self.write(" ");
        }
        self.write("}");
    }

    pub(super) fn try_emit_list_comp_collect(
        &mut self,
        block_ty: &BirType,
        stmts: &[BirStmt],
        tail: Option<&BirExpr>,
        ctx: &FnCtx<'_>,
    ) -> bool {
        if !matches!(block_ty, BirType::List(_)) || stmts.len() != 2 {
            return false;
        }
        let BirStmtKind::Let {
            local: comp_local,
            value: init_val,
        } = &stmts[0].kind
        else {
            return false;
        };
        if !matches!(&init_val.kind, BirExprKind::List(elems) if elems.is_empty()) {
            return false;
        }
        let Some(tail_expr) = tail else {
            return false;
        };
        if expr_local_id(tail_expr) != Some(*comp_local) {
            return false;
        }
        let BirStmtKind::For {
            binding,
            iter,
            by_ref,
            body,
        } = &stmts[1].kind
        else {
            return false;
        };
        if body.len() != 1 {
            return false;
        }
        let BirStmtKind::Expr(BirExpr {
            kind:
                BirExprKind::Call {
                    callee: BirCallee::Method { receiver, name },
                    args,
                    ..
                },
            ..
        }) = &body[0].kind
        else {
            return false;
        };
        if name != "push"
            || args.len() != 1
            || expr_local_id(receiver) != Some(*comp_local)
            || expr_has_control_flow(&args[0])
        {
            return false;
        }

        let is_range = matches!(iter.kind, BirExprKind::Range { .. })
            || matches!(
                &iter.kind,
                BirExprKind::Call {
                    callee: BirCallee::Builtin(n),
                    ..
                } if n == "range" || n == "range_inclusive"
            );
        if !is_range && *by_ref != BorrowMode::Owned {
            return false;
        }

        self.write("(");
        self.emit_expr(iter, ctx, 0);
        self.write(")");
        if !is_range {
            self.write(".into_iter()");
        }
        self.write(".map(|");
        if ctx.local_is_mut(*binding) {
            self.write("mut ");
        }
        self.write(&ctx.local_name(*binding));
        self.write("| ");
        self.emit_expr(&args[0], ctx, 0);
        self.write(").collect::<");
        self.emit_type(block_ty);
        self.write(">()");
        true
    }

    /// Emits `expr` as a method/field/postfix receiver without unnecessary parens,
    /// unwrapping transparent ownership wrappers and smart-pointer guards cleanly.
    pub(super) fn emit_receiver(&mut self, expr: &BirExpr, ctx: &FnCtx<'_>) {
        match &expr.kind {
            BirExprKind::Move(inner)
            | BirExprKind::Copy(inner)
            | BirExprKind::Borrow(inner)
            | BirExprKind::MutBorrow(inner) => self.emit_receiver(inner, ctx),
            BirExprKind::UnwrapPtr {
                kind,
                expr: inner,
                mutable,
            } => match kind {
                SmartPtrKind::None | SmartPtrKind::Box | SmartPtrKind::Rc | SmartPtrKind::Arc => {
                    self.emit_receiver(inner, ctx);
                }
                SmartPtrKind::RcRefCell => {
                    self.emit_receiver(inner, ctx);
                    if *mutable {
                        self.write(".borrow_mut()");
                    } else {
                        self.write(".borrow()");
                    }
                }
                SmartPtrKind::ArcMutex => {
                    self.emit_receiver(inner, ctx);
                    self.write_lock();
                }
                SmartPtrKind::ArcRwLock => {
                    self.emit_receiver(inner, ctx);
                    if *mutable {
                        self.write_write_lock();
                    } else {
                        self.write_read_lock();
                    }
                }
            },
            BirExprKind::Local(_)
            | BirExprKind::Lit(_)
            | BirExprKind::Field { .. }
            | BirExprKind::Call { .. }
            | BirExprKind::Clone { .. }
            | BirExprKind::Tuple(_)
            | BirExprKind::List(_)
            | BirExprKind::Dict(_)
            | BirExprKind::StructInit { .. }
            | BirExprKind::EnumInit { .. }
            | BirExprKind::Format { .. }
            | BirExprKind::Some(_)
            | BirExprKind::Ok(_)
            | BirExprKind::Err(_)
            | BirExprKind::TryPropagate(_)
            | BirExprKind::WrapPtr { .. }
            | BirExprKind::Block { .. } => self.emit_expr(expr, ctx, 14),
            _ => {
                self.write("(");
                self.emit_expr(expr, ctx, 0);
                self.write(")");
            }
        }
    }

    pub(super) fn emit_as_str_ref(&mut self, expr: &BirExpr, ctx: &FnCtx<'_>) {
        match &expr.kind {
            BirExprKind::Lit(BirLit::Str(s)) => self.emit_str_lit(s),
            BirExprKind::Borrow(inner) => {
                if let BirExprKind::Lit(BirLit::Str(s)) = &inner.kind {
                    self.emit_str_lit(s);
                } else {
                    self.emit_expr(expr, ctx, 0);
                }
            }
            _ if is_borrowed_str(expr, ctx) => self.emit_expr(expr, ctx, 0),
            _ => {
                self.write("&");
                self.emit_expr(expr, ctx, 13);
            }
        }
    }

    pub(super) fn emit_turbofish(&mut self, type_args: &[BirType]) {
        if type_args.is_empty() {
            return;
        }
        self.write("::<");
        for (i, a) in type_args.iter().enumerate() {
            if i > 0 {
                self.write(", ");
            }
            self.emit_type(a);
        }
        self.write(">");
    }

    pub(super) fn emit_lit(&mut self, lit: &BirLit, in_pattern: bool) {
        match lit {
            BirLit::Unit => self.write("()"),
            BirLit::Bool(b) => self.write(if *b { "true" } else { "false" }),
            BirLit::Int(v) => {
                let s = v.to_string();
                self.write(&s);
            }
            BirLit::Uint(v) => {
                let s = v.to_string();
                self.write(&s);
            }
            BirLit::Float(v) => {
                if v.is_nan() {
                    self.write("f64::NAN");
                } else if v.is_infinite() {
                    if v.is_sign_positive() {
                        self.write("f64::INFINITY");
                    } else {
                        self.write("f64::NEG_INFINITY");
                    }
                } else if v.fract() == 0.0 {
                    let s = format!("{v:.1}");
                    self.write(&s);
                } else {
                    let s = format!("{v}");
                    self.write(&s);
                }
            }
            BirLit::Char(c) => {
                let s = format!("'{}'", c.escape_debug());
                self.write(&s);
            }
            BirLit::Str(s) => {
                if in_pattern {
                    self.emit_str_lit(s);
                } else {
                    self.write("String::from(");
                    self.emit_str_lit(s);
                    self.write(")");
                }
            }
            BirLit::None => self.write("None"),
        }
    }

    pub(super) fn emit_str_lit(&mut self, s: &str) {
        self.write("\"");
        let escaped: String = s.escape_debug().collect();
        self.write(&escaped);
        self.write("\"");
    }
}
