use super::*;

impl<'m, 'a> FnEmitter<'m, 'a> {
    pub(super) fn lower_stmt(&mut self, stmt: &BirStmt) {
        if self.is_terminated() {
            return;
        }
        match &stmt.kind {
            BirStmtKind::Let { local, value } => {
                let val = self.lower_expr(value);
                self.store_local(*local, val);
            }
            BirStmtKind::Assign { target, value } => {
                let val = self.lower_expr(value);
                if let Some((ptr, target_ty)) = self.lower_place_ptr(target) {
                    if !matches!(target_ty, BirType::Unit | BirType::Never) {
                        let llvm_ty = self.m.types.llvm_value_type(&target_ty);
                        let coerced = self.coerce_val(val, &llvm_ty, &target_ty);
                        let align = self.m.types.type_align(self.m.module, &target_ty).max(1);
                        self.push_inst(format!(
                            "store {llvm_ty} {}, ptr {ptr}, align {align}",
                            coerced.operand
                        ));
                    }
                }
            }
            BirStmtKind::AugAssign { target, op, value } => {
                if let Some((ptr, target_ty)) = self.lower_place_ptr(target) {
                    let llvm_ty = self.m.types.llvm_value_type(&target_ty);
                    let align = self.m.types.type_align(self.m.module, &target_ty).max(1);
                    let cur_reg = self.fresh_tmp();
                    self.push_inst(format!(
                        "{cur_reg} = load {llvm_ty}, ptr {ptr}, align {align}"
                    ));
                    let lhs = LoweredVal {
                        llvm_ty: llvm_ty.clone(),
                        operand: cur_reg,
                        bir_ty: target_ty.clone(),
                    };
                    let rhs = self.lower_expr(value);
                    let rhs = self.coerce_val(rhs, &llvm_ty, &target_ty);
                    let res = self.emit_binary_op(*op, lhs, rhs, &target_ty);
                    let res = self.coerce_val(res, &llvm_ty, &target_ty);
                    self.push_inst(format!(
                        "store {llvm_ty} {}, ptr {ptr}, align {align}",
                        res.operand
                    ));
                }
            }
            BirStmtKind::Expr(expr) => {
                let _ = self.lower_expr(expr);
            }
            BirStmtKind::Return(opt_expr) => {
                self.lower_return(opt_expr.as_ref());
            }
            BirStmtKind::Raise(err_expr) => {
                self.lower_raise(err_expr);
            }
            BirStmtKind::If {
                cond,
                then_body,
                else_body,
            } => {
                self.lower_if_stmt(cond, then_body, else_body);
            }
            BirStmtKind::While { cond, body } => {
                self.lower_while_stmt(cond, body);
            }
            BirStmtKind::For {
                binding,
                iter,
                by_ref,
                body,
            } => {
                self.lower_for_stmt(*binding, iter, *by_ref, body);
            }
            BirStmtKind::Match { scrutinee, arms } => {
                self.lower_match_stmt(scrutinee, arms);
            }
            BirStmtKind::Break => {
                if let Some(targets) = self.loop_stack.last().cloned() {
                    self.push_term(format!("br label %{}", targets.break_bb));
                } else {
                    self.push_comment("break outside loop");
                    self.push_term("unreachable");
                }
            }
            BirStmtKind::Continue => {
                if let Some(targets) = self.loop_stack.last().cloned() {
                    self.push_term(format!("br label %{}", targets.continue_bb));
                } else {
                    self.push_comment("continue outside loop");
                    self.push_term("unreachable");
                }
            }
            BirStmtKind::WithScope {
                binding,
                resource,
                body,
            } => {
                self.push_comment("with scope");
                let res_val = self.lower_expr(resource);
                if let Some(local) = binding {
                    self.store_local(*local, res_val);
                }
                for s in body {
                    if self.is_terminated() {
                        break;
                    }
                    self.lower_stmt(s);
                }
            }
            BirStmtKind::Spawn { body, .. } => {
                self.push_comment("spawn block lowered sequentially in direct LLVM v0");
                self.m.diagnostics.emit(
                    Diagnostic::note(
                        "`spawn:` block lowered sequentially in direct LLVM backend v0",
                    )
                    .with_primary_label(stmt.span, "spawn block"),
                );
                for s in body {
                    if self.is_terminated() {
                        break;
                    }
                    self.lower_stmt(s);
                }
            }
            BirStmtKind::UnsafeBlock { body } => {
                self.push_comment("unsafe block");
                for s in body {
                    if self.is_terminated() {
                        break;
                    }
                    self.lower_stmt(s);
                }
            }
            BirStmtKind::InlineRust { code } => {
                self.push_comment(format!("inline rust skipped: {}", code.replace('\n', " ")));
                self.m.diagnostics.emit(
                    Diagnostic::warning("inline `rust:` statement skipped by direct LLVM backend")
                        .with_primary_label(stmt.span, "Rust-only escape hatch"),
                );
            }
        }
    }

    pub(super) fn lower_return(&mut self, opt_expr: Option<&BirExpr>) {
        if self.sig.is_c_main {
            if let Some(e) = opt_expr {
                let _ = self.lower_expr(e);
            }
            self.push_term("ret i32 0");
            return;
        }

        if self.func.err_ty.is_some() {
            let res_llvm_ty = self.sig.llvm_ret_ty.clone();
            let eff_bir = self.sig.effective_ret_bir_ty.clone();
            if let Some(e) = opt_expr {
                let val = self.lower_expr(e);
                if matches!(e.ty, BirType::Result { .. }) {
                    let coerced = self.coerce_val(val, &res_llvm_ty, &eff_bir);
                    self.push_term(format!("ret {res_llvm_ty} {}", coerced.operand));
                    return;
                }
                let ok_llvm_ty = self.m.types.llvm_value_type(&self.func.ret_ty);
                let ok_val = self.coerce_val(val, &ok_llvm_ty, &self.func.ret_ty);
                let r0 = self.fresh_tmp();
                let r1 = self.fresh_tmp();
                self.push_inst(format!(
                    "{r0} = insertvalue {res_llvm_ty} zeroinitializer, i1 true, 0"
                ));
                self.push_inst(format!(
                    "{r1} = insertvalue {res_llvm_ty} {r0}, {ok_llvm_ty} {}, 1",
                    ok_val.operand
                ));
                self.push_term(format!("ret {res_llvm_ty} {r1}"));
            } else {
                let r0 = self.fresh_tmp();
                self.push_inst(format!(
                    "{r0} = insertvalue {res_llvm_ty} zeroinitializer, i1 true, 0"
                ));
                self.push_term(format!("ret {res_llvm_ty} {r0}"));
            }
            return;
        }

        if self.sig.llvm_ret_ty == "void" {
            if let Some(e) = opt_expr {
                let _ = self.lower_expr(e);
            }
            self.push_term("ret void");
        } else if let Some(e) = opt_expr {
            let val = self.lower_expr(e);
            let ret_llvm = self.sig.llvm_ret_ty.clone();
            let ret_bir = self.func.ret_ty.clone();
            let coerced = self.coerce_val(val, &ret_llvm, &ret_bir);
            self.push_term(format!("ret {ret_llvm} {}", coerced.operand));
        } else {
            let ret_llvm = self.sig.llvm_ret_ty.clone();
            self.push_term(format!("ret {ret_llvm} zeroinitializer"));
        }
    }

    pub(super) fn lower_raise(&mut self, err_expr: &BirExpr) {
        let err_val = self.lower_expr(err_expr);
        self.emit_error_exit(err_val);
    }

    pub(super) fn emit_error_exit(&mut self, err_val: LoweredVal) {
        if let Some(try_target) = self.try_stack.last().cloned() {
            let err_llvm_ty = self.m.types.llvm_value_type(&try_target.err_bir_ty);
            let coerced = self.coerce_val(err_val, &err_llvm_ty, &try_target.err_bir_ty);
            let r0 = self.fresh_tmp();
            let r1 = self.fresh_tmp();
            self.push_inst(format!(
                "{r0} = insertvalue {} zeroinitializer, i1 false, 0",
                try_target.result_llvm_ty
            ));
            self.push_inst(format!(
                "{r1} = insertvalue {} {r0}, {err_llvm_ty} {}, 2",
                try_target.result_llvm_ty, coerced.operand
            ));
            let res_bir = BirType::result(try_target.ok_bir_ty, try_target.err_bir_ty);
            let align = self.m.types.type_align(self.m.module, &res_bir).max(1);
            self.push_inst(format!(
                "store {} {r1}, ptr {}, align {align}",
                try_target.result_llvm_ty, try_target.result_slot
            ));
            self.push_term(format!("br label %{}", try_target.exit_bb));
            return;
        }

        if self.sig.is_c_main {
            self.push_term("ret i32 1");
            return;
        }

        if let Some(err_bir_ty) = self.func.err_ty.clone() {
            let res_llvm_ty = self.sig.llvm_ret_ty.clone();
            let err_llvm_ty = self.m.types.llvm_value_type(&err_bir_ty);
            let coerced = self.coerce_val(err_val, &err_llvm_ty, &err_bir_ty);
            let r0 = self.fresh_tmp();
            let r1 = self.fresh_tmp();
            self.push_inst(format!(
                "{r0} = insertvalue {res_llvm_ty} zeroinitializer, i1 false, 0"
            ));
            self.push_inst(format!(
                "{r1} = insertvalue {res_llvm_ty} {r0}, {err_llvm_ty} {}, 2",
                coerced.operand
            ));
            self.push_term(format!("ret {res_llvm_ty} {r1}"));
        } else {
            self.m.declare_abort();
            self.push_inst("call void @abort()");
            self.push_term("unreachable");
        }
    }

    pub(super) fn lower_if_stmt(
        &mut self,
        cond: &BirExpr,
        then_body: &[BirStmt],
        else_body: &[BirStmt],
    ) {
        let cval = self.lower_cond(cond);
        let then_bb = self.fresh_bb("if.then");
        let end_bb = self.fresh_bb("if.end");

        if else_body.is_empty() {
            self.push_term(format!(
                "br i1 {}, label %{then_bb}, label %{end_bb}",
                cval.operand
            ));

            self.start_bb(then_bb);
            for s in then_body {
                if self.is_terminated() {
                    break;
                }
                self.lower_stmt(s);
            }
            if !self.is_terminated() {
                self.push_term(format!("br label %{end_bb}"));
            }

            self.start_bb(end_bb);
        } else {
            let else_bb = self.fresh_bb("if.else");
            self.push_term(format!(
                "br i1 {}, label %{then_bb}, label %{else_bb}",
                cval.operand
            ));

            self.start_bb(then_bb);
            for s in then_body {
                if self.is_terminated() {
                    break;
                }
                self.lower_stmt(s);
            }
            let then_falls = !self.is_terminated();
            if then_falls {
                self.push_term(format!("br label %{end_bb}"));
            }

            self.start_bb(else_bb);
            for s in else_body {
                if self.is_terminated() {
                    break;
                }
                self.lower_stmt(s);
            }
            let else_falls = !self.is_terminated();
            if else_falls {
                self.push_term(format!("br label %{end_bb}"));
            }

            if then_falls || else_falls {
                self.start_bb(end_bb);
            }
        }
    }

    pub(super) fn lower_while_stmt(&mut self, cond: &BirExpr, body: &[BirStmt]) {
        let cond_bb = self.fresh_bb("while.cond");
        let body_bb = self.fresh_bb("while.body");
        let end_bb = self.fresh_bb("while.end");

        self.push_term(format!("br label %{cond_bb}"));

        self.start_bb(cond_bb.clone());
        let cval = self.lower_cond(cond);
        self.push_term(format!(
            "br i1 {}, label %{body_bb}, label %{end_bb}",
            cval.operand
        ));

        self.loop_stack.push(LoopTargets {
            break_bb: end_bb.clone(),
            continue_bb: cond_bb.clone(),
        });
        self.start_bb(body_bb);
        for s in body {
            if self.is_terminated() {
                break;
            }
            self.lower_stmt(s);
        }
        if !self.is_terminated() {
            self.push_term(format!("br label %{cond_bb}"));
        }
        self.loop_stack.pop();

        self.start_bb(end_bb);
    }

    pub(super) fn lower_for_stmt(
        &mut self,
        binding: LocalId,
        iter: &BirExpr,
        _by_ref: BorrowMode,
        body: &[BirStmt],
    ) {
        // Case 1: Range expression or `range(...)` builtin
        if let Some(RangeParts {
            start: start_expr,
            end: end_expr,
            step: step_expr,
            inclusive,
        }) = extract_range_parts(iter)
        {
            let bind_ty = self
                .func
                .local(binding)
                .map(|l| l.ty.clone())
                .unwrap_or(BirType::I32);
            let idx_bir_ty = if bind_ty.is_integer() {
                bind_ty
            } else {
                BirType::I32
            };
            let idx_llvm_ty = self.m.types.llvm_value_type(&idx_bir_ty);
            let align = self.m.types.type_align(self.m.module, &idx_bir_ty).max(1);

            let start_val = match start_expr {
                Some(e) => {
                    let v = self.lower_expr(e);
                    self.coerce_val(v, &idx_llvm_ty, &idx_bir_ty)
                }
                None => LoweredVal {
                    llvm_ty: idx_llvm_ty.clone(),
                    operand: "0".to_owned(),
                    bir_ty: idx_bir_ty.clone(),
                },
            };
            let end_val = match end_expr {
                Some(e) => {
                    let v = self.lower_expr(e);
                    self.coerce_val(v, &idx_llvm_ty, &idx_bir_ty)
                }
                None => LoweredVal {
                    llvm_ty: idx_llvm_ty.clone(),
                    operand: "0".to_owned(),
                    bir_ty: idx_bir_ty.clone(),
                },
            };
            let step_val = match step_expr {
                Some(e) => {
                    let v = self.lower_expr(e);
                    self.coerce_val(v, &idx_llvm_ty, &idx_bir_ty)
                }
                None => LoweredVal {
                    llvm_ty: idx_llvm_ty.clone(),
                    operand: "1".to_owned(),
                    bir_ty: idx_bir_ty.clone(),
                },
            };

            let counter_slot = self.alloc_temp_slot(&idx_llvm_ty, align, "for.idx");
            self.push_inst(format!(
                "store {idx_llvm_ty} {}, ptr {counter_slot}, align {align}",
                start_val.operand
            ));

            let cond_bb = self.fresh_bb("for.cond");
            let body_bb = self.fresh_bb("for.body");
            let step_bb = self.fresh_bb("for.step");
            let end_bb = self.fresh_bb("for.end");

            self.push_term(format!("br label %{cond_bb}"));

            self.start_bb(cond_bb.clone());
            let cur = self.fresh_tmp();
            self.push_inst(format!(
                "{cur} = load {idx_llvm_ty}, ptr {counter_slot}, align {align}"
            ));
            let cmp_pred = match (TypeContext::is_unsigned_int(&idx_bir_ty), inclusive) {
                (false, false) => "slt",
                (false, true) => "sle",
                (true, false) => "ult",
                (true, true) => "ule",
            };
            let cmp = self.fresh_tmp();
            self.push_inst(format!(
                "{cmp} = icmp {cmp_pred} {idx_llvm_ty} {cur}, {}",
                end_val.operand
            ));
            self.push_term(format!("br i1 {cmp}, label %{body_bb}, label %{end_bb}"));

            self.loop_stack.push(LoopTargets {
                break_bb: end_bb.clone(),
                continue_bb: step_bb.clone(),
            });
            self.start_bb(body_bb);
            self.store_local(
                binding,
                LoweredVal {
                    llvm_ty: idx_llvm_ty.clone(),
                    operand: cur,
                    bir_ty: idx_bir_ty.clone(),
                },
            );
            for s in body {
                if self.is_terminated() {
                    break;
                }
                self.lower_stmt(s);
            }
            if !self.is_terminated() {
                self.push_term(format!("br label %{step_bb}"));
            }
            self.loop_stack.pop();

            self.start_bb(step_bb);
            let cur2 = self.fresh_tmp();
            let next = self.fresh_tmp();
            self.push_inst(format!(
                "{cur2} = load {idx_llvm_ty}, ptr {counter_slot}, align {align}"
            ));
            self.push_inst(format!(
                "{next} = add {idx_llvm_ty} {cur2}, {}",
                step_val.operand
            ));
            self.push_inst(format!(
                "store {idx_llvm_ty} {next}, ptr {counter_slot}, align {align}"
            ));
            self.push_term(format!("br label %{cond_bb}"));

            self.start_bb(end_bb);
            return;
        }

        // Case 2: Iterating over a `List(elem_ty)` (owned or borrowed)
        let peeled_iter_ty = peel_ref(&iter.ty);
        if let BirType::List(elem_ty) = peeled_iter_ty {
            let elem_ty = elem_ty.as_ref().clone();
            let list_val = self.lower_expr(iter);
            let list_agg = if list_val.llvm_ty == "ptr" {
                let loaded = self.fresh_tmp();
                self.push_inst(format!(
                    "{loaded} = load %struct.BagList, ptr {}, align 8",
                    list_val.operand
                ));
                loaded
            } else {
                list_val.operand
            };

            let data_ptr = self.fresh_tmp();
            let len_val = self.fresh_tmp();
            self.push_inst(format!(
                "{data_ptr} = extractvalue %struct.BagList {list_agg}, 0"
            ));
            self.push_inst(format!(
                "{len_val} = extractvalue %struct.BagList {list_agg}, 1"
            ));

            let idx_slot = self.alloc_temp_slot("i64", 8, "for.idx");
            self.push_inst(format!("store i64 0, ptr {idx_slot}, align 8"));

            let cond_bb = self.fresh_bb("for.cond");
            let body_bb = self.fresh_bb("for.body");
            let step_bb = self.fresh_bb("for.step");
            let end_bb = self.fresh_bb("for.end");

            self.push_term(format!("br label %{cond_bb}"));

            self.start_bb(cond_bb.clone());
            let cur_idx = self.fresh_tmp();
            let cmp = self.fresh_tmp();
            self.push_inst(format!("{cur_idx} = load i64, ptr {idx_slot}, align 8"));
            self.push_inst(format!("{cmp} = icmp slt i64 {cur_idx}, {len_val}"));
            self.push_term(format!("br i1 {cmp}, label %{body_bb}, label %{end_bb}"));

            self.loop_stack.push(LoopTargets {
                break_bb: end_bb.clone(),
                continue_bb: step_bb.clone(),
            });
            self.start_bb(body_bb);
            let elem_llvm_ty = self.m.types.llvm_value_type(&elem_ty);
            let elem_align = self.m.types.type_align(self.m.module, &elem_ty).max(1);
            let elem_ptr = self.fresh_tmp();
            self.push_inst(format!(
                "{elem_ptr} = getelementptr inbounds {elem_llvm_ty}, ptr {data_ptr}, i64 {cur_idx}"
            ));
            let elem_reg = self.fresh_tmp();
            self.push_inst(format!(
                "{elem_reg} = load {elem_llvm_ty}, ptr {elem_ptr}, align {elem_align}"
            ));
            self.store_local(
                binding,
                LoweredVal {
                    llvm_ty: elem_llvm_ty,
                    operand: elem_reg,
                    bir_ty: elem_ty,
                },
            );
            for s in body {
                if self.is_terminated() {
                    break;
                }
                self.lower_stmt(s);
            }
            if !self.is_terminated() {
                self.push_term(format!("br label %{step_bb}"));
            }
            self.loop_stack.pop();

            self.start_bb(step_bb);
            let idx2 = self.fresh_tmp();
            let next_idx = self.fresh_tmp();
            self.push_inst(format!("{idx2} = load i64, ptr {idx_slot}, align 8"));
            self.push_inst(format!("{next_idx} = add i64 {idx2}, 1"));
            self.push_inst(format!("store i64 {next_idx}, ptr {idx_slot}, align 8"));
            self.push_term(format!("br label %{cond_bb}"));

            self.start_bb(end_bb);
            return;
        }

        // Fallback: evaluate iter expression and skip body gracefully
        let _ = self.lower_expr(iter);
        self.push_comment("unsupported iterable type in for loop");
    }

    pub(super) fn lower_match_stmt(&mut self, scrutinee: &BirExpr, arms: &[BirMatchArm]) {
        if arms.is_empty() {
            let _ = self.lower_expr(scrutinee);
            return;
        }

        let scrut_val = self.lower_expr(scrutinee);
        let base_bir_ty = peel_ref(&scrutinee.ty).clone();

        // Dispatch specialized `switch` for algebraic enums when no guards are present
        if let BirType::Enum { id, name, .. } = &base_bir_ty {
            if let Some(enum_def) = self.m.types.find_enum(self.m.module, Some(*id), Some(name)) {
                let enum_def = enum_def.clone();
                if arms.iter().all(|a| {
                    a.guard.is_none()
                        && matches!(
                            a.pattern,
                            BirPattern::Variant { .. }
                                | BirPattern::Wildcard
                                | BirPattern::Bind { .. }
                        )
                }) {
                    self.lower_enum_switch_match(scrut_val, &enum_def, arms);
                    return;
                }
            }
        }

        // Dispatch `Option<T>` match cleanly
        if let BirType::Option(inner_ty) = &base_bir_ty {
            let inner_ty = inner_ty.as_ref().clone();
            self.lower_option_match(scrut_val, &inner_ty, arms);
            return;
        }

        // Dispatch `Result<T, E>` match cleanly
        if let BirType::Result { ok, err } = &base_bir_ty {
            let ok = ok.as_ref().clone();
            let err = err.as_ref().clone();
            self.lower_result_match(scrut_val, &ok, &err, arms);
            return;
        }

        // Dispatch integer/bool/char `switch` when arms are simple literals/wildcard
        if (base_bir_ty.is_integer() || matches!(base_bir_ty, BirType::Bool | BirType::Char))
            && arms.iter().all(|a| {
                a.guard.is_none()
                    && matches!(
                        a.pattern,
                        BirPattern::Literal(_) | BirPattern::Wildcard | BirPattern::Bind { .. }
                    )
            })
        {
            self.lower_int_switch_match(scrut_val, &base_bir_ty, arms);
            return;
        }

        // Generic cascading match fallback
        self.lower_cascading_match(scrut_val, &base_bir_ty, arms);
    }

    pub(super) fn ensure_scrutinee_ptr(&mut self, scrut: &LoweredVal, base_ty: &BirType) -> String {
        if scrut.llvm_ty == "ptr" && !matches!(base_ty, BirType::Str | BirType::SmartPtr { .. }) {
            scrut.operand.clone()
        } else {
            let llvm_ty = self.m.types.llvm_value_type(base_ty);
            let align = self.m.types.type_align(self.m.module, base_ty).max(1);
            let slot = self.alloc_temp_slot(&llvm_ty, align, "match.scrut");
            let coerced = self.coerce_val(scrut.clone(), &llvm_ty, base_ty);
            self.push_inst(format!(
                "store {llvm_ty} {}, ptr {slot}, align {align}",
                coerced.operand
            ));
            slot
        }
    }

    pub(super) fn lower_enum_switch_match(
        &mut self,
        scrut_val: LoweredVal,
        enum_def: &BirEnum,
        arms: &[BirMatchArm],
    ) {
        let enum_ty = BirType::Enum {
            id: enum_def.id,
            name: enum_def.name.clone(),
            type_args: Vec::new(),
        };
        let enum_llvm = enum_llvm_name(&enum_def.name);
        let scrut_ptr = self.ensure_scrutinee_ptr(&scrut_val, &enum_ty);

        let tag_ptr = self.fresh_tmp();
        let tag_val = self.fresh_tmp();
        self.push_inst(format!(
            "{tag_ptr} = getelementptr inbounds {enum_llvm}, ptr {scrut_ptr}, i32 0, i32 0"
        ));
        self.push_inst(format!("{tag_val} = load i32, ptr {tag_ptr}, align 4"));

        let end_bb = self.fresh_bb("match.end");
        let default_bb = self.fresh_bb("match.default");

        let mut arm_bbs: Vec<String> = Vec::with_capacity(arms.len());
        let mut cases: Vec<(u32, String)> = Vec::new();
        let mut default_arm_idx: Option<usize> = None;

        for (i, arm) in arms.iter().enumerate() {
            let bb = self.fresh_bb(&format!("match.arm{i}"));
            match &arm.pattern {
                BirPattern::Variant { variant, .. } => {
                    if let Some(layout) = self.m.types.enum_layouts.get(&enum_def.id) {
                        if let Some(&tag_idx) = layout.variant_indices.get(variant) {
                            cases.push((tag_idx, bb.clone()));
                        }
                    }
                }
                BirPattern::Wildcard | BirPattern::Bind { .. } => {
                    default_arm_idx.get_or_insert(i);
                }
                _ => {}
            }
            arm_bbs.push(bb);
        }

        let switch_default = default_arm_idx
            .map(|i| arm_bbs[i].clone())
            .unwrap_or_else(|| default_bb.clone());

        let mut switch_inst = format!("switch i32 {tag_val}, label %{switch_default} [");
        for (tag_idx, bb) in &cases {
            let _ = write!(switch_inst, " i32 {tag_idx}, label %{bb}");
        }
        switch_inst.push_str(" ]");
        self.push_term(switch_inst);

        let mut any_falls = false;

        for (i, arm) in arms.iter().enumerate() {
            self.start_bb(arm_bbs[i].clone());
            match &arm.pattern {
                BirPattern::Variant {
                    variant, fields, ..
                } => {
                    if let Some(vdef) = enum_def.variants.iter().find(|v| v.name == *variant) {
                        if !vdef.fields.is_empty() && !fields.is_empty() {
                            let payload_ptr = self.fresh_tmp();
                            self.push_inst(format!(
                                "{payload_ptr} = getelementptr inbounds {enum_llvm}, ptr {scrut_ptr}, i32 0, i32 1"
                            ));
                            let variant_llvm = enum_variant_llvm_name(&enum_def.name, &vdef.name);
                            for (pos, (opt_fname, pat)) in fields.iter().enumerate() {
                                let field_idx = opt_fname
                                    .as_deref()
                                    .and_then(|nm| vdef.fields.iter().position(|f| f.name == nm))
                                    .unwrap_or(pos);
                                if let Some(fdef) = vdef.fields.get(field_idx) {
                                    let f_llvm = self.m.types.llvm_value_type(&fdef.ty);
                                    let f_align =
                                        self.m.types.type_align(self.m.module, &fdef.ty).max(1);
                                    let f_ptr = self.fresh_tmp();
                                    let f_val = self.fresh_tmp();
                                    self.push_inst(format!(
                                        "{f_ptr} = getelementptr inbounds {variant_llvm}, ptr {payload_ptr}, i32 0, i32 {field_idx}"
                                    ));
                                    self.push_inst(format!(
                                        "{f_val} = load {f_llvm}, ptr {f_ptr}, align {f_align}"
                                    ));
                                    self.bind_pattern(
                                        pat,
                                        LoweredVal {
                                            llvm_ty: f_llvm,
                                            operand: f_val,
                                            bir_ty: fdef.ty.clone(),
                                        },
                                    );
                                }
                            }
                        }
                    }
                }
                BirPattern::Bind { local, .. } => {
                    let loaded = if scrut_val.llvm_ty == "ptr" {
                        let tmp = self.fresh_tmp();
                        self.push_inst(format!(
                            "{tmp} = load {enum_llvm}, ptr {}, align 8",
                            scrut_val.operand
                        ));
                        LoweredVal {
                            llvm_ty: enum_llvm.clone(),
                            operand: tmp,
                            bir_ty: enum_ty.clone(),
                        }
                    } else {
                        scrut_val.clone()
                    };
                    self.store_local(*local, loaded);
                }
                _ => {}
            }

            for s in &arm.body {
                if self.is_terminated() {
                    break;
                }
                self.lower_stmt(s);
            }
            if !self.is_terminated() {
                any_falls = true;
                self.push_term(format!("br label %{end_bb}"));
            }
        }

        if default_arm_idx.is_none() {
            self.start_bb(default_bb);
            self.push_term("unreachable");
        }

        if any_falls {
            self.start_bb(end_bb);
        }
    }

    pub(super) fn lower_option_match(
        &mut self,
        scrut_val: LoweredVal,
        inner_ty: &BirType,
        arms: &[BirMatchArm],
    ) {
        let opt_bir = BirType::option(inner_ty.clone());
        let opt_llvm = self.m.types.llvm_value_type(&opt_bir);
        let opt_agg = if scrut_val.llvm_ty == "ptr" {
            let align = self.m.types.type_align(self.m.module, &opt_bir).max(1);
            let tmp = self.fresh_tmp();
            self.push_inst(format!(
                "{tmp} = load {opt_llvm}, ptr {}, align {align}",
                scrut_val.operand
            ));
            tmp
        } else {
            scrut_val.operand.clone()
        };

        let is_some = self.fresh_tmp();
        self.push_inst(format!("{is_some} = extractvalue {opt_llvm} {opt_agg}, 0"));

        let end_bb = self.fresh_bb("match.end");
        let mut some_idx = None;
        let mut none_idx = None;
        let mut fallback_idx = None;
        for (i, arm) in arms.iter().enumerate() {
            match &arm.pattern {
                BirPattern::Variant { variant, .. } if variant == "Some" => {
                    some_idx.get_or_insert(i);
                }
                BirPattern::Variant { variant, .. } if variant == "None" => {
                    none_idx.get_or_insert(i);
                }
                BirPattern::Literal(BirLit::None) => {
                    none_idx.get_or_insert(i);
                }
                BirPattern::Wildcard | BirPattern::Bind { .. } => {
                    fallback_idx.get_or_insert(i);
                }
                _ => {}
            }
        }

        let some_bb = self.fresh_bb("match.some");
        let none_bb = self.fresh_bb("match.none");
        self.push_term(format!(
            "br i1 {is_some}, label %{some_bb}, label %{none_bb}"
        ));

        let mut any_falls = false;

        // Some branch
        self.start_bb(some_bb);
        if let Some(idx) = some_idx.or(fallback_idx) {
            let arm = &arms[idx];
            if let BirPattern::Variant { fields, .. } = &arm.pattern {
                if let Some((_, pat)) = fields.first() {
                    let payload = self.fresh_tmp();
                    self.push_inst(format!("{payload} = extractvalue {opt_llvm} {opt_agg}, 1"));
                    let inner_llvm = self.m.types.llvm_value_type(inner_ty);
                    self.bind_pattern(
                        pat,
                        LoweredVal {
                            llvm_ty: inner_llvm,
                            operand: payload,
                            bir_ty: inner_ty.clone(),
                        },
                    );
                }
            } else if let BirPattern::Bind { local, .. } = &arm.pattern {
                self.store_local(
                    *local,
                    LoweredVal {
                        llvm_ty: opt_llvm.clone(),
                        operand: opt_agg.clone(),
                        bir_ty: opt_bir.clone(),
                    },
                );
            }
            for s in &arm.body {
                if self.is_terminated() {
                    break;
                }
                self.lower_stmt(s);
            }
            if !self.is_terminated() {
                any_falls = true;
                self.push_term(format!("br label %{end_bb}"));
            }
        } else {
            any_falls = true;
            self.push_term(format!("br label %{end_bb}"));
        }

        // None branch
        self.start_bb(none_bb);
        if let Some(idx) = none_idx.or(fallback_idx) {
            let arm = &arms[idx];
            for s in &arm.body {
                if self.is_terminated() {
                    break;
                }
                self.lower_stmt(s);
            }
            if !self.is_terminated() {
                any_falls = true;
                self.push_term(format!("br label %{end_bb}"));
            }
        } else {
            any_falls = true;
            self.push_term(format!("br label %{end_bb}"));
        }

        if any_falls {
            self.start_bb(end_bb);
        }
    }

    pub(super) fn lower_result_match(
        &mut self,
        scrut_val: LoweredVal,
        ok_ty: &BirType,
        err_ty: &BirType,
        arms: &[BirMatchArm],
    ) {
        let res_bir = BirType::result(ok_ty.clone(), err_ty.clone());
        let res_llvm = self.m.types.llvm_value_type(&res_bir);
        let res_agg = if scrut_val.llvm_ty == "ptr" {
            let align = self.m.types.type_align(self.m.module, &res_bir).max(1);
            let tmp = self.fresh_tmp();
            self.push_inst(format!(
                "{tmp} = load {res_llvm}, ptr {}, align {align}",
                scrut_val.operand
            ));
            tmp
        } else {
            scrut_val.operand.clone()
        };

        let is_ok = self.fresh_tmp();
        self.push_inst(format!("{is_ok} = extractvalue {res_llvm} {res_agg}, 0"));

        let end_bb = self.fresh_bb("match.end");
        let mut ok_idx = None;
        let mut err_idx = None;
        let mut fallback_idx = None;
        for (i, arm) in arms.iter().enumerate() {
            match &arm.pattern {
                BirPattern::Variant { variant, .. } if variant == "Ok" => {
                    ok_idx.get_or_insert(i);
                }
                BirPattern::Variant { variant, .. } if variant == "Err" => {
                    err_idx.get_or_insert(i);
                }
                BirPattern::Wildcard | BirPattern::Bind { .. } => {
                    fallback_idx.get_or_insert(i);
                }
                _ => {}
            }
        }

        let ok_bb = self.fresh_bb("match.ok");
        let err_bb = self.fresh_bb("match.err");
        self.push_term(format!("br i1 {is_ok}, label %{ok_bb}, label %{err_bb}"));

        let mut any_falls = false;

        // Ok branch
        self.start_bb(ok_bb);
        if let Some(idx) = ok_idx.or(fallback_idx) {
            let arm = &arms[idx];
            if let BirPattern::Variant { fields, .. } = &arm.pattern {
                if let Some((_, pat)) = fields.first() {
                    if !matches!(ok_ty, BirType::Unit | BirType::Never) {
                        let payload = self.fresh_tmp();
                        self.push_inst(format!("{payload} = extractvalue {res_llvm} {res_agg}, 1"));
                        let ok_llvm = self.m.types.llvm_value_type(ok_ty);
                        self.bind_pattern(
                            pat,
                            LoweredVal {
                                llvm_ty: ok_llvm,
                                operand: payload,
                                bir_ty: ok_ty.clone(),
                            },
                        );
                    }
                }
            }
            for s in &arm.body {
                if self.is_terminated() {
                    break;
                }
                self.lower_stmt(s);
            }
            if !self.is_terminated() {
                any_falls = true;
                self.push_term(format!("br label %{end_bb}"));
            }
        } else {
            any_falls = true;
            self.push_term(format!("br label %{end_bb}"));
        }

        // Err branch
        self.start_bb(err_bb);
        if let Some(idx) = err_idx.or(fallback_idx) {
            let arm = &arms[idx];
            if let BirPattern::Variant { fields, .. } = &arm.pattern {
                if let Some((_, pat)) = fields.first() {
                    if !matches!(err_ty, BirType::Unit | BirType::Never) {
                        let payload = self.fresh_tmp();
                        self.push_inst(format!("{payload} = extractvalue {res_llvm} {res_agg}, 2"));
                        let err_llvm = self.m.types.llvm_value_type(err_ty);
                        self.bind_pattern(
                            pat,
                            LoweredVal {
                                llvm_ty: err_llvm,
                                operand: payload,
                                bir_ty: err_ty.clone(),
                            },
                        );
                    }
                }
            }
            for s in &arm.body {
                if self.is_terminated() {
                    break;
                }
                self.lower_stmt(s);
            }
            if !self.is_terminated() {
                any_falls = true;
                self.push_term(format!("br label %{end_bb}"));
            }
        } else {
            any_falls = true;
            self.push_term(format!("br label %{end_bb}"));
        }

        if any_falls {
            self.start_bb(end_bb);
        }
    }

    pub(super) fn lower_int_switch_match(
        &mut self,
        scrut_val: LoweredVal,
        base_ty: &BirType,
        arms: &[BirMatchArm],
    ) {
        let int_llvm = self.m.types.llvm_value_type(base_ty);
        let scrut = self.coerce_val(scrut_val, &int_llvm, base_ty);
        let end_bb = self.fresh_bb("match.end");
        let default_bb = self.fresh_bb("match.default");

        let mut arm_bbs = Vec::with_capacity(arms.len());
        let mut cases: Vec<(String, String)> = Vec::new();
        let mut default_arm_idx: Option<usize> = None;

        for (i, arm) in arms.iter().enumerate() {
            let bb = self.fresh_bb(&format!("match.arm{i}"));
            match &arm.pattern {
                BirPattern::Literal(BirLit::Int(v)) => cases.push((v.to_string(), bb.clone())),
                BirPattern::Literal(BirLit::Uint(v)) => cases.push((v.to_string(), bb.clone())),
                BirPattern::Literal(BirLit::Bool(b)) => {
                    cases.push((if *b { "1" } else { "0" }.to_owned(), bb.clone()))
                }
                BirPattern::Literal(BirLit::Char(c)) => {
                    cases.push(((*c as u32).to_string(), bb.clone()))
                }
                BirPattern::Wildcard | BirPattern::Bind { .. } => {
                    default_arm_idx.get_or_insert(i);
                }
                _ => {}
            }
            arm_bbs.push(bb);
        }

        let switch_default = default_arm_idx
            .map(|i| arm_bbs[i].clone())
            .unwrap_or_else(|| default_bb.clone());

        let mut switch_inst = format!(
            "switch {int_llvm} {}, label %{switch_default} [",
            scrut.operand
        );
        for (lit, bb) in &cases {
            let _ = write!(switch_inst, " {int_llvm} {lit}, label %{bb}");
        }
        switch_inst.push_str(" ]");
        self.push_term(switch_inst);

        let mut any_falls = false;
        for (i, arm) in arms.iter().enumerate() {
            self.start_bb(arm_bbs[i].clone());
            if let BirPattern::Bind { local, .. } = &arm.pattern {
                self.store_local(*local, scrut.clone());
            }
            for s in &arm.body {
                if self.is_terminated() {
                    break;
                }
                self.lower_stmt(s);
            }
            if !self.is_terminated() {
                any_falls = true;
                self.push_term(format!("br label %{end_bb}"));
            }
        }

        if default_arm_idx.is_none() {
            self.start_bb(default_bb);
            any_falls = true;
            self.push_term(format!("br label %{end_bb}"));
        }

        if any_falls {
            self.start_bb(end_bb);
        }
    }

    pub(super) fn lower_cascading_match(
        &mut self,
        scrut_val: LoweredVal,
        base_ty: &BirType,
        arms: &[BirMatchArm],
    ) {
        let end_bb = self.fresh_bb("match.end");

        for (i, arm) in arms.iter().enumerate() {
            let body_bb = self.fresh_bb(&format!("match.body{i}"));
            let next_bb = self.fresh_bb(&format!("match.next{i}"));
            let matched = self.test_pattern(&arm.pattern, &scrut_val, base_ty);
            self.push_term(format!(
                "br i1 {}, label %{body_bb}, label %{next_bb}",
                matched.operand
            ));

            self.start_bb(body_bb);
            self.bind_pattern(&arm.pattern, scrut_val.clone());
            if let Some(guard) = &arm.guard {
                let gval = self.lower_cond(guard);
                let guarded_bb = self.fresh_bb(&format!("match.guard{i}"));
                self.push_term(format!(
                    "br i1 {}, label %{guarded_bb}, label %{next_bb}",
                    gval.operand
                ));
                self.start_bb(guarded_bb);
            }
            for s in &arm.body {
                if self.is_terminated() {
                    break;
                }
                self.lower_stmt(s);
            }
            if !self.is_terminated() {
                self.push_term(format!("br label %{end_bb}"));
            }

            self.start_bb(next_bb);
        }

        self.push_term(format!("br label %{end_bb}"));
        self.start_bb(end_bb);
    }

    pub(super) fn test_pattern(
        &mut self,
        pat: &BirPattern,
        scrut: &LoweredVal,
        base_ty: &BirType,
    ) -> LoweredVal {
        match pat {
            BirPattern::Wildcard | BirPattern::Bind { .. } => LoweredVal {
                llvm_ty: "i1".to_owned(),
                operand: "true".to_owned(),
                bir_ty: BirType::Bool,
            },
            BirPattern::Literal(lit) => {
                let lit_val = self.lower_lit(lit, base_ty);
                self.emit_binary_op(BirBinOp::Eq, scrut.clone(), lit_val, &BirType::Bool)
            }
            BirPattern::Or(pats) => {
                let mut acc = LoweredVal {
                    llvm_ty: "i1".to_owned(),
                    operand: "false".to_owned(),
                    bir_ty: BirType::Bool,
                };
                for p in pats {
                    let sub = self.test_pattern(p, scrut, base_ty);
                    let tmp = self.fresh_tmp();
                    self.push_inst(format!("{tmp} = or i1 {}, {}", acc.operand, sub.operand));
                    acc = LoweredVal {
                        llvm_ty: "i1".to_owned(),
                        operand: tmp,
                        bir_ty: BirType::Bool,
                    };
                }
                acc
            }
            BirPattern::Variant {
                enum_name, variant, ..
            } => {
                if let Some(edef) = self.m.types.find_enum(self.m.module, None, Some(enum_name)) {
                    let eid = edef.id;
                    let ename = edef.name.clone();
                    let expected_tag = self
                        .m
                        .types
                        .enum_layouts
                        .get(&eid)
                        .and_then(|l| l.variant_indices.get(variant))
                        .copied()
                        .unwrap_or(0);
                    let scrut_ptr = self.ensure_scrutinee_ptr(scrut, base_ty);
                    let enum_llvm = enum_llvm_name(&ename);
                    let tag_ptr = self.fresh_tmp();
                    let tag_val = self.fresh_tmp();
                    let cmp = self.fresh_tmp();
                    self.push_inst(format!(
                        "{tag_ptr} = getelementptr inbounds {enum_llvm}, ptr {scrut_ptr}, i32 0, i32 0"
                    ));
                    self.push_inst(format!("{tag_val} = load i32, ptr {tag_ptr}, align 4"));
                    self.push_inst(format!("{cmp} = icmp eq i32 {tag_val}, {expected_tag}"));
                    LoweredVal {
                        llvm_ty: "i1".to_owned(),
                        operand: cmp,
                        bir_ty: BirType::Bool,
                    }
                } else {
                    LoweredVal {
                        llvm_ty: "i1".to_owned(),
                        operand: "true".to_owned(),
                        bir_ty: BirType::Bool,
                    }
                }
            }
            BirPattern::Tuple(_) | BirPattern::Struct { .. } => LoweredVal {
                llvm_ty: "i1".to_owned(),
                operand: "true".to_owned(),
                bir_ty: BirType::Bool,
            },
        }
    }

    pub(super) fn bind_pattern(&mut self, pat: &BirPattern, val: LoweredVal) {
        match pat {
            BirPattern::Bind { local, .. } => {
                self.store_local(*local, val);
            }
            BirPattern::Tuple(subpats) => {
                if let BirType::Tuple(elem_tys) = &val.bir_ty {
                    for (idx, sub) in subpats.iter().enumerate() {
                        if let Some(ety) = elem_tys.get(idx) {
                            let extracted = self.fresh_tmp();
                            self.push_inst(format!(
                                "{extracted} = extractvalue {} {}, {idx}",
                                val.llvm_ty, val.operand
                            ));
                            let ellvm = self.m.types.llvm_value_type(ety);
                            self.bind_pattern(
                                sub,
                                LoweredVal {
                                    llvm_ty: ellvm,
                                    operand: extracted,
                                    bir_ty: ety.clone(),
                                },
                            );
                        }
                    }
                }
            }
            BirPattern::Struct {
                struct_name,
                fields,
            } => {
                if let Some(sdef) = self
                    .m
                    .types
                    .find_struct(self.m.module, None, Some(struct_name))
                {
                    let sdef = sdef.clone();
                    for (fname, sub) in fields {
                        if let Some(idx) = sdef.fields.iter().position(|f| f.name == *fname) {
                            let fty = &sdef.fields[idx].ty;
                            let extracted = self.fresh_tmp();
                            self.push_inst(format!(
                                "{extracted} = extractvalue {} {}, {idx}",
                                val.llvm_ty, val.operand
                            ));
                            let fllvm = self.m.types.llvm_value_type(fty);
                            self.bind_pattern(
                                sub,
                                LoweredVal {
                                    llvm_ty: fllvm,
                                    operand: extracted,
                                    bir_ty: fty.clone(),
                                },
                            );
                        }
                    }
                }
            }
            _ => {}
        }
    }

    pub(super) fn store_local(&mut self, id: LocalId, val: LoweredVal) {
        let Some(storage) = self.locals.get(&id).cloned() else {
            return;
        };
        match storage {
            LocalStorage::Alloca {
                ptr_reg,
                val_llvm_ty,
                bir_ty,
                align,
            } => {
                let coerced = self.coerce_val(val, &val_llvm_ty, &bir_ty);
                self.push_inst(format!(
                    "store {val_llvm_ty} {}, ptr {ptr_reg}, align {align}",
                    coerced.operand
                ));
            }
            LocalStorage::RefParam {
                ptr_reg,
                pointee_bir_ty,
            } => {
                let llvm_ty = self.m.types.llvm_value_type(&pointee_bir_ty);
                let align = self
                    .m
                    .types
                    .type_align(self.m.module, &pointee_bir_ty)
                    .max(1);
                let coerced = self.coerce_val(val, &llvm_ty, &pointee_bir_ty);
                self.push_inst(format!(
                    "store {llvm_ty} {}, ptr {ptr_reg}, align {align}",
                    coerced.operand
                ));
            }
            LocalStorage::Unit => {}
        }
    }

    pub(super) fn lower_place_ptr(&mut self, place: &BirPlace) -> Option<(String, BirType)> {
        match place {
            BirPlace::Local(id) => match self.locals.get(id).cloned()? {
                LocalStorage::Alloca {
                    ptr_reg, bir_ty, ..
                } => Some((ptr_reg, bir_ty)),
                LocalStorage::RefParam {
                    ptr_reg,
                    pointee_bir_ty,
                } => Some((ptr_reg, pointee_bir_ty)),
                LocalStorage::Unit => None,
            },
            BirPlace::Deref(inner) => {
                let (ptr, ty) = self.lower_place_ptr(inner)?;
                match ty {
                    BirType::SmartPtr { inner, .. } | BirType::Ref { inner, .. } => {
                        let loaded = self.fresh_tmp();
                        self.push_inst(format!("{loaded} = load ptr, ptr {ptr}, align 8"));
                        Some((loaded, *inner))
                    }
                    other => Some((ptr, other)),
                }
            }
            BirPlace::Field { base, field } => {
                let (base_ptr, base_ty) = self.lower_place_ptr(base)?;
                let (deref_ptr, struct_ty) = self.peel_pointer_chain(base_ptr, base_ty);
                let (field_idx, field_ty, agg_llvm) = self.resolve_field(&struct_ty, field)?;
                let gep = self.fresh_tmp();
                self.push_inst(format!(
                    "{gep} = getelementptr inbounds {agg_llvm}, ptr {deref_ptr}, i32 0, i32 {field_idx}"
                ));
                Some((gep, field_ty))
            }
            BirPlace::Index { base, index } => {
                let (base_ptr, base_ty) = self.lower_place_ptr(base)?;
                let (deref_ptr, coll_ty) = self.peel_pointer_chain(base_ptr, base_ty);
                if let BirType::List(elem_ty) = coll_ty {
                    let elem_ty = *elem_ty;
                    let idx_val = self.lower_expr(index);
                    let idx64 = self.coerce_val(idx_val, "i64", &BirType::I64);
                    let elem_llvm = self.m.types.llvm_value_type(&elem_ty);
                    let elem_ptr =
                        self.emit_list_elem_ptr(&deref_ptr, true, &idx64.operand, &elem_llvm);
                    Some((elem_ptr, elem_ty))
                } else {
                    None
                }
            }
        }
    }

    pub(super) fn peel_pointer_chain(
        &mut self,
        mut ptr: String,
        mut ty: BirType,
    ) -> (String, BirType) {
        loop {
            match ty {
                BirType::SmartPtr { inner, .. } | BirType::Ref { inner, .. } => {
                    let loaded = self.fresh_tmp();
                    self.push_inst(format!("{loaded} = load ptr, ptr {ptr}, align 8"));
                    ptr = loaded;
                    ty = *inner;
                }
                _ => return (ptr, ty),
            }
        }
    }

    pub(super) fn resolve_field(
        &self,
        base_ty: &BirType,
        field: &str,
    ) -> Option<(usize, BirType, String)> {
        match base_ty {
            BirType::Struct { id, name, .. } => {
                let sdef = self
                    .m
                    .types
                    .find_struct(self.m.module, Some(*id), Some(name))?;
                let idx = sdef.fields.iter().position(|f| f.name == field)?;
                Some((
                    idx,
                    sdef.fields[idx].ty.clone(),
                    struct_llvm_name(&sdef.name),
                ))
            }
            BirType::Tuple(elems) => {
                let idx: usize = field.parse().ok()?;
                let ety = elems.get(idx)?.clone();
                Some((idx, ety, self.m.types.llvm_value_type(base_ty)))
            }
            _ => None,
        }
    }
}

/// Decomposed `range(...)` / `a..b` iteration bounds.
struct RangeParts<'a> {
    start: Option<&'a BirExpr>,
    end: Option<&'a BirExpr>,
    step: Option<&'a BirExpr>,
    inclusive: bool,
}

fn extract_range_parts(iter: &BirExpr) -> Option<RangeParts<'_>> {
    match &iter.kind {
        BirExprKind::Range {
            start,
            end,
            inclusive,
        } => Some(RangeParts {
            start: start.as_deref(),
            end: end.as_deref(),
            step: None,
            inclusive: *inclusive,
        }),
        BirExprKind::Call {
            callee: BirCallee::Builtin(name),
            args,
            ..
        } if name == "range" => {
            let (start, end, step) = match args.as_slice() {
                [e] => (None, Some(e), None),
                [s, e] => (Some(s), Some(e), None),
                [s, e, st] => (Some(s), Some(e), Some(st)),
                _ => return None,
            };
            Some(RangeParts {
                start,
                end,
                step,
                inclusive: false,
            })
        }
        _ => None,
    }
}
