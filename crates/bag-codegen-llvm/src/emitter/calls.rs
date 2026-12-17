use super::*;

impl<'m, 'a> FnEmitter<'m, 'a> {
    pub(super) fn lower_call(
        &mut self,
        callee: &BirCallee,
        args: &[BirExpr],
        result_ty: &BirType,
    ) -> LoweredVal {
        match callee {
            BirCallee::Builtin(name) => self.lower_builtin_call(name, args, result_ty),
            BirCallee::Fn(fn_id, name) => {
                if let Some(sig) = self.m.fn_sigs.get(fn_id).cloned() {
                    self.emit_direct_fn_call(&sig, args, result_ty)
                } else {
                    self.emit_external_call(name, args, result_ty)
                }
            }
            BirCallee::Method { receiver, name } => {
                self.lower_method_call(receiver, name, args, result_ty)
            }
            BirCallee::External(path) => self.emit_external_call(path, args, result_ty),
            BirCallee::Value(callee_expr) => {
                let fn_ptr = self.lower_expr(callee_expr);
                let lowered_args: Vec<LoweredVal> =
                    args.iter().map(|a| self.lower_expr(a)).collect();
                let arg_strs: Vec<String> = lowered_args
                    .iter()
                    .map(|a| format!("{} {}", a.llvm_ty, a.operand))
                    .collect();
                let ret_llvm = self.m.types.llvm_ret_type(result_ty);
                if ret_llvm == "void" {
                    self.push_inst(format!(
                        "call void {}({})",
                        fn_ptr.operand,
                        arg_strs.join(", ")
                    ));
                    LoweredVal::unit()
                } else {
                    let reg = self.fresh_tmp();
                    self.push_inst(format!(
                        "{reg} = call {ret_llvm} {}({})",
                        fn_ptr.operand,
                        arg_strs.join(", ")
                    ));
                    LoweredVal {
                        llvm_ty: ret_llvm,
                        operand: reg,
                        bir_ty: result_ty.clone(),
                    }
                }
            }
        }
    }

    pub(super) fn emit_direct_fn_call(
        &mut self,
        sig: &FnSig,
        args: &[BirExpr],
        result_ty: &BirType,
    ) -> LoweredVal {
        let mut arg_strs = Vec::with_capacity(args.len());
        for (idx, arg_expr) in args.iter().enumerate() {
            if let Some(p_sig) = sig.params.get(idx) {
                let val = self.lower_arg_for_param(arg_expr, p_sig);
                arg_strs.push(format!("{} {}", val.llvm_ty, val.operand));
            } else {
                let val = self.lower_expr(arg_expr);
                arg_strs.push(format!("{} {}", val.llvm_ty, val.operand));
            }
        }

        if sig.llvm_ret_ty == "void" {
            self.push_inst(format!(
                "call void @{}({})",
                sig.symbol,
                arg_strs.join(", ")
            ));
            LoweredVal::unit()
        } else {
            let reg = self.fresh_tmp();
            self.push_inst(format!(
                "{reg} = call {} @{}({})",
                sig.llvm_ret_ty,
                sig.symbol,
                arg_strs.join(", ")
            ));
            let val = LoweredVal {
                llvm_ty: sig.llvm_ret_ty.clone(),
                operand: reg,
                bir_ty: sig.effective_ret_bir_ty.clone(),
            };
            let expected_llvm = self.m.types.llvm_value_type(result_ty);
            if matches!(result_ty, BirType::Unit | BirType::Never) {
                LoweredVal::unit()
            } else if val.llvm_ty != expected_llvm {
                self.coerce_val(val, &expected_llvm, result_ty)
            } else {
                val
            }
        }
    }

    pub(super) fn lower_arg_for_param(
        &mut self,
        arg_expr: &BirExpr,
        p_sig: &ParamSig,
    ) -> LoweredVal {
        match p_sig.borrow {
            BorrowMode::SharedRef | BorrowMode::MutRef => {
                if matches!(p_sig.bir_ty, BirType::Str) {
                    let v = self.lower_expr(arg_expr);
                    return self.coerce_val(v, "ptr", &BirType::Str);
                }
                if matches!(
                    arg_expr.kind,
                    BirExprKind::Borrow(_) | BirExprKind::MutBorrow(_)
                ) {
                    return self.lower_expr(arg_expr);
                }
                if let Some(addr) = self.try_lower_addr(arg_expr) {
                    return LoweredVal {
                        llvm_ty: "ptr".to_owned(),
                        operand: addr,
                        bir_ty: BirType::borrowed(p_sig.borrow, p_sig.bir_ty.clone()),
                    };
                }
                let val = self.lower_expr(arg_expr);
                if val.llvm_ty == "ptr" {
                    return val;
                }
                let align = self.m.types.type_align(self.m.module, &p_sig.bir_ty).max(1);
                let slot = self.alloc_temp_slot(&val.llvm_ty, align, "arg.ref");
                self.push_inst(format!(
                    "store {} {}, ptr {slot}, align {align}",
                    val.llvm_ty, val.operand
                ));
                LoweredVal {
                    llvm_ty: "ptr".to_owned(),
                    operand: slot,
                    bir_ty: BirType::borrowed(p_sig.borrow, p_sig.bir_ty.clone()),
                }
            }
            BorrowMode::Owned => {
                let val = self.lower_expr(arg_expr);
                self.coerce_val(val, &p_sig.llvm_ty, &p_sig.bir_ty)
            }
        }
    }

    pub(super) fn lower_method_call(
        &mut self,
        receiver: &BirExpr,
        method_name: &str,
        args: &[BirExpr],
        result_ty: &BirType,
    ) -> LoweredVal {
        let base_ty = peel_ref_and_smart_ptr(&receiver.ty);

        // Builtin methods on Str / List / Dict
        if method_name == "len" && args.is_empty() {
            match base_ty {
                BirType::Str => {
                    let s = self.lower_expr(receiver);
                    return self.emit_strlen_i32(s, result_ty);
                }
                BirType::List(_) => {
                    let lv = self.lower_expr(receiver);
                    return self.emit_list_len(lv, result_ty);
                }
                BirType::Dict { .. } => {
                    let dv = self.lower_expr(receiver);
                    return self.emit_dict_len(dv, result_ty);
                }
                _ => {}
            }
        }
        if method_name == "is_empty" && args.is_empty() {
            match base_ty {
                BirType::Str | BirType::List(_) | BirType::Dict { .. } => {
                    let len = self.lower_method_call(receiver, "len", &[], &BirType::I32);
                    let cmp = self.fresh_tmp();
                    self.push_inst(format!("{cmp} = icmp eq i32 {}, 0", len.operand));
                    return LoweredVal {
                        llvm_ty: "i1".to_owned(),
                        operand: cmp,
                        bir_ty: BirType::Bool,
                    };
                }
                _ => {}
            }
        }
        if method_name == "clone" && args.is_empty() {
            return self.lower_expr(receiver);
        }

        // User-defined struct or enum method
        if let Some(owner_name) = type_owner_name(base_ty) {
            if let Some(&fn_id) = self
                .m
                .method_map
                .get(&(owner_name.clone(), method_name.to_owned()))
            {
                if let Some(sig) = self.m.fn_sigs.get(&fn_id).cloned() {
                    let mut all_args = Vec::with_capacity(args.len() + 1);
                    all_args.push(receiver.clone());
                    all_args.extend(args.iter().cloned());
                    return self.emit_direct_fn_call(&sig, &all_args, result_ty);
                }
            }
        }

        // Fallback external method call
        let mut all_args = Vec::with_capacity(args.len() + 1);
        all_args.push(receiver.clone());
        all_args.extend(args.iter().cloned());
        let mangled = format!(
            "{}__{}",
            type_owner_name(base_ty).unwrap_or_else(|| "ext".to_owned()),
            method_name
        );
        self.emit_external_call(&mangled, &all_args, result_ty)
    }

    pub(super) fn lower_builtin_call(
        &mut self,
        name: &str,
        args: &[BirExpr],
        result_ty: &BirType,
    ) -> LoweredVal {
        match name {
            "print" | "println" => {
                self.lower_print_builtin(args);
                LoweredVal::unit()
            }
            "len" if args.len() == 1 => {
                let base_ty = peel_ref_and_smart_ptr(&args[0].ty);
                let val = self.lower_expr(&args[0]);
                match base_ty {
                    BirType::Str => self.emit_strlen_i32(val, result_ty),
                    BirType::List(_) => self.emit_list_len(val, result_ty),
                    BirType::Dict { .. } => self.emit_dict_len(val, result_ty),
                    _ => LoweredVal {
                        llvm_ty: "i32".to_owned(),
                        operand: "0".to_owned(),
                        bir_ty: BirType::I32,
                    },
                }
            }
            "sqrt" if args.len() == 1 => {
                let v = self.lower_expr(&args[0]);
                let res = self.fresh_tmp();
                if v.llvm_ty == "float" {
                    self.m.declare_sqrt_f32();
                    self.push_inst(format!(
                        "{res} = call float @llvm.sqrt.f32(float {})",
                        v.operand
                    ));
                    LoweredVal {
                        llvm_ty: "float".to_owned(),
                        operand: res,
                        bir_ty: BirType::F32,
                    }
                } else {
                    let dv = self.coerce_val(v, "double", &BirType::F64);
                    self.m.declare_sqrt_f64();
                    self.push_inst(format!(
                        "{res} = call double @llvm.sqrt.f64(double {})",
                        dv.operand
                    ));
                    LoweredVal {
                        llvm_ty: "double".to_owned(),
                        operand: res,
                        bir_ty: BirType::F64,
                    }
                }
            }
            "abs" if args.len() == 1 => {
                let v = self.lower_expr(&args[0]);
                let res = self.fresh_tmp();
                if TypeContext::is_float(&v.bir_ty) {
                    if v.llvm_ty == "float" {
                        self.m.declare_fabs_f32();
                        self.push_inst(format!(
                            "{res} = call float @llvm.fabs.f32(float {})",
                            v.operand
                        ));
                    } else {
                        self.m.declare_fabs_f64();
                        self.push_inst(format!(
                            "{res} = call double @llvm.fabs.f64(double {})",
                            v.operand
                        ));
                    }
                } else {
                    let is_neg = self.fresh_tmp();
                    let neg = self.fresh_tmp();
                    self.push_inst(format!(
                        "{is_neg} = icmp slt {} {}, 0",
                        v.llvm_ty, v.operand
                    ));
                    self.push_inst(format!("{neg} = sub {} 0, {}", v.llvm_ty, v.operand));
                    self.push_inst(format!(
                        "{res} = select i1 {is_neg}, {} {neg}, {} {}",
                        v.llvm_ty, v.llvm_ty, v.operand
                    ));
                }
                LoweredVal {
                    llvm_ty: v.llvm_ty,
                    operand: res,
                    bir_ty: result_ty.clone(),
                }
            }
            "pow" if args.len() == 2 => {
                let l = self.lower_expr(&args[0]);
                let r = self.lower_expr(&args[1]);
                self.emit_binary_op(BirBinOp::Pow, l, r, result_ty)
            }
            "min" | "max" if args.len() == 2 => {
                let l = self.lower_expr(&args[0]);
                let r = self.lower_expr(&args[1]);
                let r = self.coerce_val(r, &l.llvm_ty, &l.bir_ty);
                let cmp_op = if name == "min" {
                    BirBinOp::Lt
                } else {
                    BirBinOp::Gt
                };
                let cmp = self.emit_binary_op(cmp_op, l.clone(), r.clone(), &BirType::Bool);
                let res = self.fresh_tmp();
                self.push_inst(format!(
                    "{res} = select i1 {}, {} {}, {} {}",
                    cmp.operand, l.llvm_ty, l.operand, r.llvm_ty, r.operand
                ));
                LoweredVal {
                    llvm_ty: l.llvm_ty,
                    operand: res,
                    bir_ty: result_ty.clone(),
                }
            }
            "panic" | "unreachable" => {
                for a in args {
                    let _ = self.lower_expr(a);
                }
                self.m.declare_abort();
                self.push_inst("call void @abort()");
                let llvm_ty = self.m.types.llvm_value_type(result_ty);
                LoweredVal {
                    llvm_ty,
                    operand: "undef".to_owned(),
                    bir_ty: result_ty.clone(),
                }
            }
            other => self.emit_external_call(&format!("bag_builtin_{other}"), args, result_ty),
        }
    }

    pub(super) fn lower_print_builtin(&mut self, args: &[BirExpr]) {
        if args.is_empty() {
            self.m.declare_puts();
            let empty_sym = self.m.strings.intern("");
            let _ = self.fresh_tmp();
            self.push_inst(format!("call i32 @puts(ptr {empty_sym})"));
            return;
        }

        let mut fmt = String::new();
        let mut printf_args: Vec<(String, String)> = Vec::new();

        for (i, arg) in args.iter().enumerate() {
            if i > 0 {
                fmt.push(' ');
            }
            let val = self.lower_expr(arg);
            let (spec, promoted) = self.promote_for_printf(val);
            fmt.push_str(spec);
            printf_args.push(promoted);
        }
        fmt.push('\n');

        self.m.declare_printf();
        let fmt_sym = self.m.strings.intern(&fmt);
        let mut call_args = vec![format!("ptr {fmt_sym}")];
        for (ty, op) in printf_args {
            call_args.push(format!("{ty} {op}"));
        }
        let call_reg = self.fresh_tmp();
        self.push_inst(format!(
            "{call_reg} = call i32 (ptr, ...) @printf({})",
            call_args.join(", ")
        ));
    }

    pub(super) fn promote_for_printf(
        &mut self,
        val: LoweredVal,
    ) -> (&'static str, (String, String)) {
        match &val.bir_ty {
            BirType::Str => ("%s", ("ptr".to_owned(), val.operand)),
            BirType::F32 => {
                let ext = self.fresh_tmp();
                self.push_inst(format!("{ext} = fpext float {} to double", val.operand));
                ("%f", ("double".to_owned(), ext))
            }
            BirType::F64 => ("%f", ("double".to_owned(), val.operand)),
            BirType::I64 | BirType::Isize => ("%lld", ("i64".to_owned(), val.operand)),
            BirType::U64 | BirType::Usize => ("%llu", ("i64".to_owned(), val.operand)),
            BirType::I32 => ("%d", ("i32".to_owned(), val.operand)),
            BirType::U32 => ("%u", ("i32".to_owned(), val.operand)),
            BirType::Char => ("%c", ("i32".to_owned(), val.operand)),
            BirType::I8 | BirType::I16 => {
                let ext = self.fresh_tmp();
                self.push_inst(format!(
                    "{ext} = sext {} {} to i32",
                    val.llvm_ty, val.operand
                ));
                ("%d", ("i32".to_owned(), ext))
            }
            BirType::U8 | BirType::U16 => {
                let ext = self.fresh_tmp();
                self.push_inst(format!(
                    "{ext} = zext {} {} to i32",
                    val.llvm_ty, val.operand
                ));
                ("%u", ("i32".to_owned(), ext))
            }
            BirType::Bool => {
                let true_sym = self.m.strings.intern("true");
                let false_sym = self.m.strings.intern("false");
                let sel = self.fresh_tmp();
                self.push_inst(format!(
                    "{sel} = select i1 {}, ptr {true_sym}, ptr {false_sym}",
                    val.operand
                ));
                ("%s", ("ptr".to_owned(), sel))
            }
            _ => {
                if val.llvm_ty == "ptr" {
                    ("%p", ("ptr".to_owned(), val.operand))
                } else if val.llvm_ty == "i64" {
                    ("%lld", ("i64".to_owned(), val.operand))
                } else if val.llvm_ty == "i32" {
                    ("%d", ("i32".to_owned(), val.operand))
                } else if val.llvm_ty == "double" {
                    ("%f", ("double".to_owned(), val.operand))
                } else {
                    let placeholder = self.m.strings.intern("<value>");
                    ("%s", ("ptr".to_owned(), placeholder))
                }
            }
        }
    }

    pub(super) fn emit_strlen_i32(&mut self, s: LoweredVal, result_ty: &BirType) -> LoweredVal {
        self.m.declare_strlen();
        let len64 = self.fresh_tmp();
        self.push_inst(format!("{len64} = call i64 @strlen(ptr {})", s.operand));
        let val = LoweredVal {
            llvm_ty: "i64".to_owned(),
            operand: len64,
            bir_ty: BirType::Usize,
        };
        let target_llvm = self.m.types.llvm_value_type(result_ty);
        self.coerce_val(val, &target_llvm, result_ty)
    }

    pub(super) fn emit_list_len(
        &mut self,
        list_val: LoweredVal,
        result_ty: &BirType,
    ) -> LoweredVal {
        let len64 = if list_val.llvm_ty == "ptr" {
            let len_ptr = self.fresh_tmp();
            let loaded = self.fresh_tmp();
            self.push_inst(format!(
                "{len_ptr} = getelementptr inbounds %struct.BagList, ptr {}, i32 0, i32 1",
                list_val.operand
            ));
            self.push_inst(format!("{loaded} = load i64, ptr {len_ptr}, align 8"));
            loaded
        } else {
            let ext = self.fresh_tmp();
            self.push_inst(format!(
                "{ext} = extractvalue %struct.BagList {}, 1",
                list_val.operand
            ));
            ext
        };
        let val = LoweredVal {
            llvm_ty: "i64".to_owned(),
            operand: len64,
            bir_ty: BirType::Usize,
        };
        let target_llvm = self.m.types.llvm_value_type(result_ty);
        self.coerce_val(val, &target_llvm, result_ty)
    }

    pub(super) fn emit_dict_len(
        &mut self,
        dict_val: LoweredVal,
        result_ty: &BirType,
    ) -> LoweredVal {
        let len64 = if dict_val.llvm_ty == "ptr" {
            let len_ptr = self.fresh_tmp();
            let loaded = self.fresh_tmp();
            self.push_inst(format!(
                "{len_ptr} = getelementptr inbounds %struct.BagDict, ptr {}, i32 0, i32 1",
                dict_val.operand
            ));
            self.push_inst(format!("{loaded} = load i64, ptr {len_ptr}, align 8"));
            loaded
        } else {
            let ext = self.fresh_tmp();
            self.push_inst(format!(
                "{ext} = extractvalue %struct.BagDict {}, 1",
                dict_val.operand
            ));
            ext
        };
        let val = LoweredVal {
            llvm_ty: "i64".to_owned(),
            operand: len64,
            bir_ty: BirType::Usize,
        };
        let target_llvm = self.m.types.llvm_value_type(result_ty);
        self.coerce_val(val, &target_llvm, result_ty)
    }

    pub(super) fn emit_external_call(
        &mut self,
        raw_name: &str,
        args: &[BirExpr],
        result_ty: &BirType,
    ) -> LoweredVal {
        let sym = sanitize_ident(&raw_name.replace("::", "__"));
        let lowered_args: Vec<LoweredVal> = args.iter().map(|a| self.lower_expr(a)).collect();
        let param_tys: Vec<String> = lowered_args.iter().map(|a| a.llvm_ty.clone()).collect();
        let ret_llvm = self.m.types.llvm_ret_type(result_ty);

        let decl = format!("declare {ret_llvm} @{sym}({})", param_tys.join(", "));
        self.m.declare_extern(&sym, &decl);

        let arg_strs: Vec<String> = lowered_args
            .iter()
            .map(|a| format!("{} {}", a.llvm_ty, a.operand))
            .collect();

        if ret_llvm == "void" {
            self.push_inst(format!("call void @{sym}({})", arg_strs.join(", ")));
            LoweredVal::unit()
        } else {
            let reg = self.fresh_tmp();
            self.push_inst(format!(
                "{reg} = call {ret_llvm} @{sym}({})",
                arg_strs.join(", ")
            ));
            LoweredVal {
                llvm_ty: ret_llvm,
                operand: reg,
                bir_ty: result_ty.clone(),
            }
        }
    }
}
