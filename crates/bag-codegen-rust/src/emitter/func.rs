use super::*;

impl Emitter<'_> {
    pub(super) fn emit_fn(&mut self, func: &BirFn, in_trait_or_trait_impl: bool) {
        let ctx = FnCtx::new(func);
        self.maybe_line_directive(func.span);

        // Special-case `async def main()`: dispatch to either the builtin zero-dependency
        // executor (`bag_std::async_rt::block_on(async move { ... })`) or `#[tokio::main]`.
        if func.is_async && func.name == "main" && !in_trait_or_trait_impl {
            match self.config.async_runtime {
                AsyncRuntime::Tokio => {
                    self.write_indent();
                    self.writeln("#[tokio::main]");
                    self.write_indent();
                    self.record_span(func.span);
                    if func.is_pub {
                        self.write("pub ");
                    }
                    self.write("async fn main(");
                    for (i, p) in func.params.iter().enumerate() {
                        if i > 0 {
                            self.write(", ");
                        }
                        self.emit_param(p, Some(&ctx), false);
                    }
                    self.write(")");
                    self.emit_ret_sig(&func.ret_ty, func.err_ty.as_ref(), false);
                    self.writeln(" {");
                    self.indent += 1;
                    for stmt in &func.body {
                        self.emit_stmt(stmt, &ctx);
                    }
                    if func.err_ty.is_some()
                        && func.ret_ty == BirType::Unit
                        && !matches!(
                            func.body.last().map(|s| &s.kind),
                            Some(BirStmtKind::Return(_) | BirStmtKind::Raise(_))
                        )
                    {
                        self.write_indent();
                        self.writeln("Result::Ok(())");
                    }
                    self.indent -= 1;
                    self.write_indent();
                    self.writeln("}");
                }
                AsyncRuntime::Builtin => {
                    self.write_indent();
                    self.record_span(func.span);
                    if func.is_pub {
                        self.write("pub ");
                    }
                    self.write("fn main(");
                    for (i, p) in func.params.iter().enumerate() {
                        if i > 0 {
                            self.write(", ");
                        }
                        self.emit_param(p, Some(&ctx), false);
                    }
                    self.write(")");
                    self.emit_ret_sig(&func.ret_ty, func.err_ty.as_ref(), false);
                    self.writeln(" {");
                    self.indent += 1;
                    self.write_indent();
                    let block_on_path = self.map_bag_std_path("bag_std::async_rt::block_on");
                    self.write(&block_on_path);
                    self.writeln("(async move {");
                    self.indent += 1;
                    if stmts_have_direct_return_or_raise(&func.body) {
                        // Rust forbids `return` directly inside an `async` block (E0267);
                        // delegate to a local `async fn __bag_main` inside `async move { ... }`.
                        self.write_indent();
                        self.write("async fn __bag_main()");
                        self.emit_ret_sig(&func.ret_ty, func.err_ty.as_ref(), false);
                        self.writeln(" {");
                        self.indent += 1;
                        for stmt in &func.body {
                            self.emit_stmt(stmt, &ctx);
                        }
                        if func.err_ty.is_some()
                            && func.ret_ty == BirType::Unit
                            && !matches!(
                                func.body.last().map(|s| &s.kind),
                                Some(BirStmtKind::Return(_) | BirStmtKind::Raise(_))
                            )
                        {
                            self.write_indent();
                            self.writeln("Result::Ok(())");
                        }
                        self.indent -= 1;
                        self.write_indent();
                        self.writeln("}");
                        self.write_indent();
                        self.writeln("__bag_main().await");
                    } else {
                        for stmt in &func.body {
                            self.emit_stmt(stmt, &ctx);
                        }
                        if func.err_ty.is_some()
                            && func.ret_ty == BirType::Unit
                            && !matches!(
                                func.body.last().map(|s| &s.kind),
                                Some(BirStmtKind::Return(_) | BirStmtKind::Raise(_))
                            )
                        {
                            self.write_indent();
                            self.writeln("Result::Ok(())");
                        }
                    }
                    self.indent -= 1;
                    self.write_indent();
                    if func.err_ty.is_some() || func.ret_ty != BirType::Unit {
                        self.writeln("})");
                    } else {
                        self.writeln("});");
                    }
                    self.indent -= 1;
                    self.write_indent();
                    self.writeln("}");
                }
            }
            return;
        }

        self.write_indent();
        self.record_span(func.span);
        if func.is_pub && !in_trait_or_trait_impl {
            self.write("pub ");
        }
        if func.is_async {
            self.write("async ");
        }
        self.write("fn ");
        self.write(&sanitize_ident(&func.name));
        self.emit_generic_params(&func.generics);
        self.write("(");
        for (i, p) in func.params.iter().enumerate() {
            if i > 0 {
                self.write(", ");
            }
            self.emit_param(p, Some(&ctx), in_trait_or_trait_impl);
        }
        self.write(")");
        self.emit_ret_sig(&func.ret_ty, func.err_ty.as_ref(), in_trait_or_trait_impl);
        self.writeln(" {");

        self.indent += 1;
        for stmt in &func.body {
            self.emit_stmt(stmt, &ctx);
        }
        // If fallible function returns `()` and does not end with Return/Raise, append `Result::Ok(())`.
        if func.err_ty.is_some()
            && func.ret_ty == BirType::Unit
            && !matches!(
                func.body.last().map(|s| &s.kind),
                Some(BirStmtKind::Return(_) | BirStmtKind::Raise(_))
            )
        {
            self.write_indent();
            self.writeln("Result::Ok(())");
        }
        self.indent -= 1;
        self.write_indent();
        self.writeln("}");
    }

    pub(super) fn emit_param(
        &mut self,
        p: &BirParam,
        ctx: Option<&FnCtx<'_>>,
        in_trait_or_trait_impl: bool,
    ) {
        let is_owned_mut =
            p.borrow == BorrowMode::Owned && ctx.is_some_and(|c| c.local_is_mut(p.local));
        if p.is_self {
            match p.borrow {
                BorrowMode::Owned => {
                    if is_owned_mut {
                        self.write("mut self");
                    } else {
                        self.write("self");
                    }
                }
                BorrowMode::SharedRef => self.write("&self"),
                BorrowMode::MutRef => self.write("&mut self"),
            }
            return;
        }
        if is_owned_mut {
            self.write("mut ");
        }
        if let Some(c) = ctx {
            self.write(&c.local_name(p.local));
        } else {
            self.write(&sanitize_ident(&p.name));
        }
        self.write(": ");
        if !in_trait_or_trait_impl {
            if let BirType::FnPtr { params, ret } = &p.ty {
                self.emit_impl_fn_type(params, ret);
                return;
            }
        }
        self.emit_borrowed_type(p.borrow, &p.ty);
    }

    pub(super) fn emit_impl_fn_type(&mut self, params: &[BirType], ret: &BirType) {
        self.write("impl Fn(");
        for (i, p) in params.iter().enumerate() {
            if i > 0 {
                self.write(", ");
            }
            self.emit_type(p);
        }
        self.write(")");
        if *ret != BirType::Unit {
            self.write(" -> ");
            self.emit_type(ret);
        }
    }

    pub(super) fn emit_ret_sig(
        &mut self,
        ret_ty: &BirType,
        err_ty: Option<&BirType>,
        in_trait_or_trait_impl: bool,
    ) {
        if let Some(err) = err_ty {
            self.write(" -> Result<");
            self.emit_type(ret_ty);
            self.write(", ");
            self.emit_type(err);
            self.write(">");
        } else if *ret_ty != BirType::Unit {
            self.write(" -> ");
            if !in_trait_or_trait_impl {
                if let BirType::FnPtr { params, ret } = ret_ty {
                    self.emit_impl_fn_type(params, ret);
                    return;
                }
            }
            self.emit_type(ret_ty);
        }
    }
}
