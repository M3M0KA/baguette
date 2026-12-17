use super::*;

impl Emitter<'_> {
    pub(super) fn emit_stmt(&mut self, stmt: &BirStmt, ctx: &FnCtx<'_>) {
        self.maybe_line_directive(stmt.span);
        match &stmt.kind {
            BirStmtKind::Let { local, value } => {
                self.write_indent();
                self.record_span(stmt.span);
                self.write("let ");
                if ctx.local_is_mut(*local) {
                    self.write("mut ");
                }
                self.write(&ctx.local_name(*local));
                if let Some(ty) = ctx.local_ty(*local) {
                    if !matches!(ty, BirType::FnPtr { .. })
                        && !contains_future_type(ty)
                        && !matches!(ty, BirType::Opaque(s) if s.is_empty() || s == "_")
                    {
                        self.write(": ");
                        self.emit_type(ty);
                    }
                }
                self.write(" = ");
                self.emit_expr(value, ctx, 0);
                self.writeln(";");
            }
            BirStmtKind::Assign { target, value } => {
                self.write_indent();
                self.record_span(stmt.span);
                // Special-case Dict index assignment: `dict[k] = v` -> `dict.insert(k, v);`
                if let BirPlace::Index { base, index } = target {
                    if is_dict_place(base, ctx) {
                        self.emit_place(base, ctx);
                        self.write(".insert(");
                        self.emit_expr(index, ctx, 0);
                        self.write(", ");
                        self.emit_expr(value, ctx, 0);
                        self.writeln(");");
                        return;
                    }
                }
                self.emit_place(target, ctx);
                self.write(" = ");
                self.emit_expr(value, ctx, 0);
                self.writeln(";");
            }
            BirStmtKind::AugAssign { target, op, value } => {
                self.write_indent();
                self.record_span(stmt.span);
                match op {
                    BirBinOp::FloorDiv => {
                        self.emit_place(target, ctx);
                        self.write(" = ");
                        match value.ty {
                            BirType::I64 => {
                                self.write("bag_floor_div_i64(");
                                self.emit_place(target, ctx);
                                self.write(", ");
                                self.emit_expr(value, ctx, 0);
                                self.write(")");
                            }
                            BirType::F32 | BirType::F64 => {
                                self.write("(");
                                self.emit_place(target, ctx);
                                self.write(" / ");
                                self.emit_expr(value, ctx, 2);
                                self.write(").floor()");
                            }
                            _ => {
                                self.write("bag_floor_div_i32(");
                                self.emit_place(target, ctx);
                                self.write(", ");
                                self.emit_expr(value, ctx, 0);
                                self.write(")");
                            }
                        }
                        self.writeln(";");
                    }
                    BirBinOp::Pow => {
                        self.emit_place(target, ctx);
                        self.write(" = ");
                        match value.ty {
                            BirType::I64 => {
                                self.write("bag_pow_i64(");
                                self.emit_place(target, ctx);
                                self.write(", ");
                                self.emit_expr(value, ctx, 0);
                                self.write(")");
                            }
                            BirType::F32 | BirType::F64 => {
                                self.emit_place(target, ctx);
                                self.write(".powf(");
                                self.emit_expr(value, ctx, 0);
                                self.write(")");
                            }
                            _ => {
                                self.write("bag_pow_i32(");
                                self.emit_place(target, ctx);
                                self.write(", ");
                                self.emit_expr(value, ctx, 0);
                                self.write(")");
                            }
                        }
                        self.writeln(";");
                    }
                    _ => {
                        self.emit_place(target, ctx);
                        self.write(" ");
                        self.write(op.as_str());
                        self.write("= ");
                        self.emit_expr(value, ctx, 0);
                        self.writeln(";");
                    }
                }
            }
            BirStmtKind::Expr(expr) => {
                self.write_indent();
                self.record_span(stmt.span);
                self.emit_expr(expr, ctx, 0);
                self.writeln(";");
            }
            BirStmtKind::Return(expr_opt) => {
                self.write_indent();
                self.record_span(stmt.span);
                if ctx.has_err {
                    match expr_opt {
                        None => self.writeln("return Result::Ok(());"),
                        Some(expr) => {
                            let already_result =
                                matches!(expr.kind, BirExprKind::Ok(_) | BirExprKind::Err(_))
                                    || matches!(expr.ty, BirType::Result { .. });
                            if already_result {
                                self.write("return ");
                                self.emit_expr(expr, ctx, 0);
                                self.writeln(";");
                            } else {
                                self.write("return Result::Ok(");
                                self.emit_expr(expr, ctx, 0);
                                self.writeln(");");
                            }
                        }
                    }
                } else {
                    match expr_opt {
                        None => self.writeln("return;"),
                        Some(expr) => {
                            self.write("return ");
                            self.emit_expr(expr, ctx, 0);
                            self.writeln(";");
                        }
                    }
                }
            }
            BirStmtKind::Raise(expr) => {
                self.write_indent();
                self.record_span(stmt.span);
                if ctx.in_async_try {
                    self.write("Result::Err::<(), _>(");
                    self.emit_expr(expr, ctx, 0);
                    self.writeln(")?;");
                } else {
                    self.write("return Result::Err(");
                    self.emit_expr(expr, ctx, 0);
                    self.writeln(");");
                }
            }
            BirStmtKind::If {
                cond,
                then_body,
                else_body,
            } => {
                self.write_indent();
                self.emit_if_chain(stmt.span, cond, then_body, else_body, ctx);
            }
            BirStmtKind::While { cond, body } => {
                self.write_indent();
                self.record_span(stmt.span);
                self.write("while ");
                self.emit_expr(cond, ctx, 0);
                self.writeln(" {");
                self.indent += 1;
                for s in body {
                    self.emit_stmt(s, ctx);
                }
                self.indent -= 1;
                self.write_indent();
                self.writeln("}");
            }
            BirStmtKind::For {
                binding,
                iter,
                by_ref,
                body,
            } => {
                self.write_indent();
                self.record_span(stmt.span);
                self.write("for ");
                if ctx.local_is_mut(*binding) {
                    self.write("mut ");
                }
                self.write(&ctx.local_name(*binding));
                self.write(" in ");
                let is_range = matches!(iter.kind, BirExprKind::Range { .. })
                    || matches!(
                        &iter.kind,
                        BirExprKind::Call {
                            callee: BirCallee::Builtin(n),
                            ..
                        } if n == "range" || n == "range_inclusive"
                    );
                if !is_range {
                    match by_ref {
                        BorrowMode::SharedRef => self.write("&"),
                        BorrowMode::MutRef => self.write("&mut "),
                        BorrowMode::Owned => {}
                    }
                }
                self.emit_expr(iter, ctx, 0);
                self.writeln(" {");
                self.indent += 1;
                for s in body {
                    self.emit_stmt(s, ctx);
                }
                self.indent -= 1;
                self.write_indent();
                self.writeln("}");
            }
            BirStmtKind::Match { scrutinee, arms } => {
                self.write_indent();
                self.record_span(stmt.span);
                self.write("match ");
                self.emit_expr(scrutinee, ctx, 0);
                self.writeln(" {");
                self.indent += 1;
                for arm in arms {
                    self.write_indent();
                    self.record_span(arm.span);
                    self.emit_pattern(&arm.pattern, ctx);
                    if let Some(g) = &arm.guard {
                        self.write(" if ");
                        self.emit_expr(g, ctx, 0);
                    }
                    self.writeln(" => {");
                    self.indent += 1;
                    for s in &arm.body {
                        self.emit_stmt(s, ctx);
                    }
                    self.indent -= 1;
                    self.write_indent();
                    self.writeln("}");
                }
                self.indent -= 1;
                self.write_indent();
                self.writeln("}");
            }
            BirStmtKind::Break => {
                self.write_indent();
                self.record_span(stmt.span);
                self.writeln("break;");
            }
            BirStmtKind::Continue => {
                self.write_indent();
                self.record_span(stmt.span);
                self.writeln("continue;");
            }
            BirStmtKind::WithScope {
                binding,
                resource,
                body,
            } => {
                self.write_indent();
                self.record_span(stmt.span);
                self.writeln("{");
                self.indent += 1;
                self.write_indent();
                self.write("let ");
                if let Some(b) = binding {
                    if ctx.local_is_mut(*b) {
                        self.write("mut ");
                    }
                    self.write(&ctx.local_name(*b));
                } else {
                    self.write("_bag_with_guard");
                }
                self.write(" = ");
                self.emit_expr(resource, ctx, 0);
                self.writeln(";");
                for s in body {
                    self.emit_stmt(s, ctx);
                }
                self.indent -= 1;
                self.write_indent();
                self.writeln("}");
            }
            BirStmtKind::Spawn { body, captured } => {
                self.write_indent();
                self.record_span(stmt.span);
                self.emit_spawn_block(body, captured, ctx, true);
                self.writeln(";");
            }
            BirStmtKind::UnsafeBlock { body } => {
                self.write_indent();
                self.record_span(stmt.span);
                self.writeln("unsafe {");
                self.indent += 1;
                for s in body {
                    self.emit_stmt(s, ctx);
                }
                self.indent -= 1;
                self.write_indent();
                self.writeln("}");
            }
            BirStmtKind::InlineRust { code } => {
                self.write_indent();
                self.record_span(stmt.span);
                self.writeln(code);
            }
        }
    }

    pub(super) fn emit_if_chain(
        &mut self,
        span: Span,
        cond: &BirExpr,
        then_body: &[BirStmt],
        else_body: &[BirStmt],
        ctx: &FnCtx<'_>,
    ) {
        self.record_span(span);
        self.write("if ");
        self.emit_expr(cond, ctx, 0);
        self.writeln(" {");
        self.indent += 1;
        for s in then_body {
            self.emit_stmt(s, ctx);
        }
        self.indent -= 1;
        self.write_indent();
        self.write("}");
        if else_body.len() == 1 {
            if let BirStmtKind::If {
                cond: ec,
                then_body: et,
                else_body: ee,
            } = &else_body[0].kind
            {
                self.write(" else ");
                self.emit_if_chain(else_body[0].span, ec, et, ee, ctx);
                return;
            }
        }
        if !else_body.is_empty() {
            self.writeln(" else {");
            self.indent += 1;
            for s in else_body {
                self.emit_stmt(s, ctx);
            }
            self.indent -= 1;
            self.write_indent();
            self.writeln("}");
        } else {
            self.write("\n");
        }
    }

    pub(super) fn emit_spawn_block(
        &mut self,
        body: &[BirStmt],
        captured: &[LocalId],
        ctx: &FnCtx<'_>,
        auto_join: bool,
    ) {
        let arc_captures: Vec<LocalId> = captured
            .iter()
            .copied()
            .filter(|id| {
                matches!(
                    ctx.local_ptr(*id),
                    SmartPtrKind::Arc | SmartPtrKind::ArcMutex | SmartPtrKind::ArcRwLock
                ) || matches!(
                    ctx.local_ty(*id),
                    Some(BirType::SmartPtr {
                        kind: SmartPtrKind::Arc | SmartPtrKind::ArcMutex | SmartPtrKind::ArcRwLock,
                        ..
                    })
                )
            })
            .collect();

        if !arc_captures.is_empty() {
            self.writeln("{");
            self.indent += 1;
            for id in &arc_captures {
                let name = ctx.local_name(*id);
                self.write_indent();
                self.write("let ");
                self.write(&name);
                self.write(" = ");
                self.write(&name);
                self.writeln(".clone();");
            }
            self.write_indent();
        }

        self.writeln("std::thread::spawn(move || {");
        self.indent += 1;
        for s in body {
            self.emit_stmt(s, ctx);
        }
        self.indent -= 1;
        self.write_indent();
        self.write("})");
        if auto_join {
            self.write(".join().unwrap()");
        }

        if !arc_captures.is_empty() {
            self.write("\n");
            self.indent -= 1;
            self.write_indent();
            self.write("}");
        }
    }
}
