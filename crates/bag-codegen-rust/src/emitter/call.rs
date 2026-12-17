use super::*;

impl Emitter<'_> {
    pub(super) fn emit_call(
        &mut self,
        callee: &BirCallee,
        type_args: &[BirType],
        args: &[BirExpr],
        ctx: &FnCtx<'_>,
    ) {
        match callee {
            BirCallee::Fn(id, name) => {
                self.write(&sanitize_ident(name));
                let callee_has_fn_param = self.module.function(*id).is_some_and(|f| {
                    f.params
                        .iter()
                        .any(|p| matches!(p.ty, BirType::FnPtr { .. }))
                });
                if !callee_has_fn_param {
                    self.emit_turbofish(type_args);
                }
                self.write("(");
                for (i, a) in args.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.emit_expr(a, ctx, 0);
                }
                self.write(")");
            }
            BirCallee::Builtin(name) => self.emit_builtin_call(name, args, ctx),
            BirCallee::External(path) => {
                let reg = StdRegistry::global();
                let mapped = self.map_bag_std_path(path);
                // If this is a static method on a generic stdlib type (`Set[int].new()` /
                // `Set.new[int]()`), place type-level generic arguments BEFORE `::method`
                // (`bag_std::collections::BagSet::<i32>::new()`) instead of after `::new`.
                if !type_args.is_empty() {
                    if let Some((tspec, mspec)) = reg.find_static_method_owner_by_rust_path(path) {
                        let n_type = tspec.type_params.len();
                        if n_type > 0 && !mspec.rust_name.contains("::") {
                            if let Some((prefix, method)) = mapped.rsplit_once("::") {
                                let split = n_type.min(type_args.len());
                                self.write(prefix);
                                self.emit_turbofish(&type_args[..split]);
                                self.write("::");
                                self.write(method);
                                self.emit_turbofish(&type_args[split..]);
                            } else {
                                self.write(&mapped);
                                self.emit_turbofish(type_args);
                            }
                        } else {
                            self.write(&mapped);
                            self.emit_turbofish(type_args);
                        }
                    } else {
                        self.write(&mapped);
                        self.emit_turbofish(type_args);
                    }
                } else {
                    self.write(&mapped);
                }
                self.write("(");
                let std_params = reg
                    .find_fn_by_rust_path(path)
                    .map(|f| f.params.as_slice())
                    .or_else(|| {
                        reg.find_static_method_by_rust_path(path)
                            .map(|m| m.params.as_slice())
                    });
                let op_spec = reg.find_op_by_rust_path(path);
                let legacy_str_ref =
                    matches!(path.as_str(), "fs::read" | "fs::write" | "fs::exists")
                        || path.ends_with("::from_json");
                for (i, a) in args.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    let op_want_str_ref = op_spec.is_some_and(|os| match i {
                        0 => {
                            os.lhs_mode == BorrowMode::SharedRef
                                && os.reverse
                                && os.rhs_ty == Some(BirType::Str)
                        }
                        1 => {
                            os.rhs_mode == BorrowMode::SharedRef
                                && !os.reverse
                                && os.rhs_ty == Some(BirType::Str)
                        }
                        _ => false,
                    });
                    let want_str_ref = std_params
                        .and_then(|ps| ps.get(i))
                        .is_some_and(|p| p.ty == BirType::Str && p.mode == BorrowMode::SharedRef)
                        || op_want_str_ref
                        || legacy_str_ref;
                    if want_str_ref {
                        self.emit_as_str_ref(a, ctx);
                    } else {
                        self.emit_expr(a, ctx, 0);
                    }
                }
                self.write(")");
            }
            BirCallee::Method { receiver, name } => {
                if let Some(mspec) = self.find_std_method_spec(&receiver.ty, name) {
                    if mspec.rust_name.contains("::") {
                        let mapped = self.map_bag_std_path(&mspec.rust_name);
                        self.write(&mapped);
                        self.emit_turbofish(type_args);
                        self.write("(");
                        match mspec.receiver_mode {
                            BorrowMode::SharedRef => {
                                if peel_type(&receiver.ty) == &BirType::Str {
                                    self.emit_as_str_ref(receiver, ctx);
                                } else if matches!(
                                    receiver.kind,
                                    BirExprKind::Borrow(_) | BirExprKind::MutBorrow(_)
                                ) {
                                    self.emit_expr(receiver, ctx, 0);
                                } else {
                                    self.write("&");
                                    self.emit_receiver(receiver, ctx);
                                }
                            }
                            BorrowMode::MutRef => {
                                if matches!(receiver.kind, BirExprKind::MutBorrow(_)) {
                                    self.emit_expr(receiver, ctx, 0);
                                } else {
                                    self.write("&mut ");
                                    self.emit_receiver(receiver, ctx);
                                }
                            }
                            BorrowMode::Owned => self.emit_expr(receiver, ctx, 0),
                        }
                        for (i, a) in args.iter().enumerate() {
                            self.write(", ");
                            let want_str_ref = mspec.params.get(i).is_some_and(|p| {
                                p.ty == BirType::Str && p.mode == BorrowMode::SharedRef
                            });
                            if want_str_ref {
                                self.emit_as_str_ref(a, ctx);
                            } else {
                                self.emit_expr(a, ctx, 0);
                            }
                        }
                        self.write(")");
                        return;
                    }
                    self.emit_receiver(receiver, ctx);
                    self.write(".");
                    self.write(&sanitize_ident(&mspec.rust_name));
                    self.emit_turbofish(type_args);
                    self.write("(");
                    for (i, a) in args.iter().enumerate() {
                        if i > 0 {
                            self.write(", ");
                        }
                        let want_str_ref = mspec.params.get(i).is_some_and(|p| {
                            p.ty == BirType::Str && p.mode == BorrowMode::SharedRef
                        });
                        if want_str_ref {
                            self.emit_as_str_ref(a, ctx);
                        } else {
                            self.emit_expr(a, ctx, 0);
                        }
                    }
                    self.write(")");
                    return;
                }
                if name == "len" && args.is_empty() && is_len_collection_type(&receiver.ty) {
                    self.write("bag_len(");
                    if matches!(
                        receiver.kind,
                        BirExprKind::Borrow(_) | BirExprKind::MutBorrow(_)
                    ) {
                        self.emit_expr(receiver, ctx, 0);
                    } else if matches!(receiver.kind, BirExprKind::UnwrapPtr { .. }) {
                        self.write("&*");
                        self.emit_receiver(receiver, ctx);
                    } else {
                        self.write("&");
                        self.emit_receiver(receiver, ctx);
                    }
                    self.write(")");
                    return;
                }
                if name == "join"
                    && args.is_empty()
                    && matches!(
                        peel_type(&receiver.ty),
                        BirType::Opaque(n) if n == "JoinHandle" || n.starts_with("JoinHandle")
                    )
                {
                    self.emit_receiver(receiver, ctx);
                    self.write(".join().unwrap()");
                    return;
                }
                if name == "clone" && args.is_empty() {
                    let mut inner_recv = receiver.as_ref();
                    while let BirExprKind::Borrow(e)
                    | BirExprKind::MutBorrow(e)
                    | BirExprKind::Move(e)
                    | BirExprKind::Copy(e) = &inner_recv.kind
                    {
                        inner_recv = e;
                    }
                    if matches!(inner_recv.kind, BirExprKind::Index { .. })
                        && !inner_recv.ty.is_copy_primitive()
                    {
                        // Non-Copy `Index` already emits `.clone()`, so avoid `(bag_index(...).clone()).clone()`.
                        self.emit_expr(inner_recv, ctx, 0);
                        return;
                    }
                }
                self.emit_receiver(receiver, ctx);
                self.write(".");
                self.write(&sanitize_ident(name));
                self.emit_turbofish(type_args);
                self.write("(");
                for (i, a) in args.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.emit_expr(a, ctx, 0);
                }
                self.write(")");
            }
            BirCallee::Value(val) => {
                self.emit_receiver(val, ctx);
                self.write("(");
                for (i, a) in args.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.emit_expr(a, ctx, 0);
                }
                self.write(")");
            }
        }
    }

    pub(super) fn emit_builtin_call(&mut self, name: &str, args: &[BirExpr], ctx: &FnCtx<'_>) {
        match name {
            "print" | "println" => match args.len() {
                0 => self.write("println!()"),
                1 => {
                    self.write("bag_println(");
                    if let BirExprKind::Lit(BirLit::Str(s)) = &args[0].kind {
                        self.emit_str_lit(s);
                    } else {
                        self.emit_expr(&args[0], ctx, 0);
                    }
                    self.write(")");
                }
                _ => {
                    self.write("println!(\"");
                    for i in 0..args.len() {
                        if i > 0 {
                            self.write(" ");
                        }
                        self.write("{}");
                    }
                    self.write("\"");
                    for a in args {
                        self.write(", ");
                        if let BirExprKind::Lit(BirLit::Str(s)) = &a.kind {
                            self.emit_str_lit(s);
                        } else {
                            self.emit_expr(a, ctx, 0);
                        }
                    }
                    self.write(")");
                }
            },
            "eprint" | "eprintln" => {
                self.write("eprintln!(\"");
                for i in 0..args.len() {
                    if i > 0 {
                        self.write(" ");
                    }
                    self.write("{}");
                }
                self.write("\"");
                for a in args {
                    self.write(", ");
                    self.emit_expr(a, ctx, 0);
                }
                self.write(")");
            }
            "len" if args.len() == 1 => {
                self.write("bag_len(");
                if matches!(args[0].kind, BirExprKind::Borrow(_))
                    || matches!(args[0].ty, BirType::Ref { .. })
                {
                    self.emit_expr(&args[0], ctx, 0);
                } else {
                    self.write("&");
                    self.emit_expr(&args[0], ctx, 13);
                }
                self.write(")");
            }
            "range" if args.len() == 1 => {
                self.write("bag_range(0, ");
                self.emit_expr(&args[0], ctx, 0);
                self.write(")");
            }
            "range" if args.len() == 2 => {
                self.write("bag_range(");
                self.emit_expr(&args[0], ctx, 0);
                self.write(", ");
                self.emit_expr(&args[1], ctx, 0);
                self.write(")");
            }
            "range_inclusive" if args.len() == 2 => {
                self.write("bag_range_inclusive(");
                self.emit_expr(&args[0], ctx, 0);
                self.write(", ");
                self.emit_expr(&args[1], ctx, 0);
                self.write(")");
            }
            "str" if args.len() == 1 => {
                self.write("bag_str(");
                self.emit_expr(&args[0], ctx, 0);
                self.write(")");
            }
            "abs" if args.len() == 1 => {
                self.emit_receiver(&args[0], ctx);
                self.write(".abs()");
            }
            "min" if args.len() == 2 => {
                self.write("std::cmp::min(");
                self.emit_expr(&args[0], ctx, 0);
                self.write(", ");
                self.emit_expr(&args[1], ctx, 0);
                self.write(")");
            }
            "max" if args.len() == 2 => {
                self.write("std::cmp::max(");
                self.emit_expr(&args[0], ctx, 0);
                self.write(", ");
                self.emit_expr(&args[1], ctx, 0);
                self.write(")");
            }
            "assert" if args.len() == 1 => {
                self.write("assert!(");
                self.emit_expr(&args[0], ctx, 0);
                self.write(")");
            }
            "assert" if args.len() >= 2 => {
                self.write("assert!(");
                self.emit_expr(&args[0], ctx, 0);
                self.write(", \"{}\", ");
                self.emit_expr(&args[1], ctx, 0);
                self.write(")");
            }
            "panic" => {
                if args.is_empty() {
                    self.write("panic!()");
                } else {
                    self.write("panic!(\"{}\", ");
                    self.emit_expr(&args[0], ctx, 0);
                    self.write(")");
                }
            }
            other => {
                self.write(other);
                self.write("(");
                for (i, a) in args.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.emit_expr(a, ctx, 0);
                }
                self.write(")");
            }
        }
    }

    pub(super) fn map_bag_std_path(&self, path: &str) -> String {
        if self.config.link_extern_bag_std {
            if let Some(rest) = path.strip_prefix("std::math::") {
                return format!("bag_std::prelude::math::{rest}");
            }
            if let Some(rest) = path.strip_prefix("fs::") {
                return format!("bag_std::fs::{rest}");
            }
            return path.to_owned();
        }
        // Fallback when `EMBEDDED_PRELUDE` is used (`link_extern_bag_std == false`).
        if let Some(rest) = path.strip_prefix("bag_std::prelude::math::") {
            return format!("__bag_rt::math::{rest}");
        }
        if let Some(rest) = path.strip_prefix("std::math::") {
            return format!("__bag_rt::math::{rest}");
        }
        if let Some(rest) = path.strip_prefix("bag_std::fs::") {
            return format!("__bag_rt::fs::{rest}");
        }
        if let Some(rest) = path.strip_prefix("bag_std::errors::") {
            return format!("__bag_rt::{rest}");
        }
        if let Some(rest) = path.strip_prefix("bag_std::async_rt::") {
            return format!("__bag_rt::async_rt::{rest}");
        }
        path.to_owned()
    }

    pub(super) fn find_std_method_spec(
        &self,
        receiver_ty: &BirType,
        method_name: &str,
    ) -> Option<&'static bag_std_registry::StdMethodSpec> {
        let base = peel_type(receiver_ty);
        let type_key = match base {
            BirType::Named { name, .. } => name.as_str(),
            BirType::Str => "str",
            BirType::List(_) => "List",
            BirType::Dict { .. } => "Dict",
            BirType::Option(_) => "Option",
            _ => return None,
        };
        StdRegistry::global().find_method(type_key, method_name)
    }
}
