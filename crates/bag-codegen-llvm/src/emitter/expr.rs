use super::*;

impl<'m, 'a> FnEmitter<'m, 'a> {
    pub(super) fn lower_cond(&mut self, expr: &BirExpr) -> LoweredVal {
        let v = self.lower_expr(expr);
        self.coerce_val(v, "i1", &BirType::Bool)
    }

    pub(super) fn lower_expr(&mut self, expr: &BirExpr) -> LoweredVal {
        match &expr.kind {
            BirExprKind::Lit(lit) => self.lower_lit(lit, &expr.ty),
            BirExprKind::Local(id) => self.lower_local_read(*id, &expr.ty),
            BirExprKind::Move(inner) | BirExprKind::Copy(inner) => self.lower_expr(inner),
            BirExprKind::Borrow(inner) | BirExprKind::MutBorrow(inner) => {
                self.lower_borrow_expr(inner, &expr.ty)
            }
            BirExprKind::Clone { expr: inner, .. } => self.lower_expr(inner),
            BirExprKind::WrapPtr { expr: inner, .. } => self.lower_wrap_ptr(inner, &expr.ty),
            BirExprKind::UnwrapPtr { expr: inner, .. } => self.lower_unwrap_ptr(inner, &expr.ty),
            BirExprKind::Unary { op, operand } => self.lower_unary(*op, operand, &expr.ty),
            BirExprKind::Binary { op, lhs, rhs } => self.lower_binary(*op, lhs, rhs, &expr.ty),
            BirExprKind::Cast {
                expr: inner,
                target_ty,
            } => {
                let val = self.lower_expr(inner);
                let target_llvm = self.m.types.llvm_value_type(target_ty);
                self.coerce_val(val, &target_llvm, target_ty)
            }
            BirExprKind::Call { callee, args, .. } => self.lower_call(callee, args, &expr.ty),
            BirExprKind::StructInit {
                struct_id,
                name,
                fields,
                ..
            } => self.lower_struct_init(*struct_id, name, fields, &expr.ty),
            BirExprKind::EnumInit {
                enum_id,
                enum_name,
                variant,
                fields,
                ..
            } => self.lower_enum_init(*enum_id, enum_name, variant, fields, &expr.ty),
            BirExprKind::Field { base, field } => self.lower_field_access(base, field, &expr.ty),
            BirExprKind::Index { base, index } => self.lower_index_access(base, index, &expr.ty),
            BirExprKind::Tuple(elems) => self.lower_tuple(elems, &expr.ty),
            BirExprKind::List(elems) => self.lower_list(elems, &expr.ty),
            BirExprKind::Dict(entries) => self.lower_dict(entries, &expr.ty),
            BirExprKind::Format { parts } => self.lower_format(parts),
            BirExprKind::Some(inner) => self.lower_some(inner, &expr.ty),
            BirExprKind::Ok(inner) => self.lower_result_ctor(true, inner, &expr.ty),
            BirExprKind::Err(inner) => self.lower_result_ctor(false, inner, &expr.ty),
            BirExprKind::TryPropagate(inner) => self.lower_try_propagate(inner, &expr.ty),
            BirExprKind::Await { inner } => {
                let _ = self.lower_expr(inner);
                let llvm_ty = self.m.types.llvm_value_type(&expr.ty);
                LoweredVal {
                    llvm_ty,
                    operand: "zeroinitializer".to_owned(),
                    bir_ty: expr.ty.clone(),
                }
            }
            BirExprKind::Raise(inner) => {
                self.lower_raise(inner);
                let llvm_ty = self.m.types.llvm_value_type(&expr.ty);
                LoweredVal {
                    llvm_ty,
                    operand: "undef".to_owned(),
                    bir_ty: expr.ty.clone(),
                }
            }
            BirExprKind::Range { start, end, .. } => {
                let s = start
                    .as_deref()
                    .map(|e| self.lower_expr(e))
                    .unwrap_or(LoweredVal {
                        llvm_ty: "i32".to_owned(),
                        operand: "0".to_owned(),
                        bir_ty: BirType::I32,
                    });
                let e = end
                    .as_deref()
                    .map(|ex| self.lower_expr(ex))
                    .unwrap_or(LoweredVal {
                        llvm_ty: "i32".to_owned(),
                        operand: "0".to_owned(),
                        bir_ty: BirType::I32,
                    });
                let r0 = self.fresh_tmp();
                let r1 = self.fresh_tmp();
                self.push_inst(format!(
                    "{r0} = insertvalue {{ i32, i32 }} undef, i32 {}, 0",
                    s.operand
                ));
                self.push_inst(format!(
                    "{r1} = insertvalue {{ i32, i32 }} {r0}, i32 {}, 1",
                    e.operand
                ));
                LoweredVal {
                    llvm_ty: "{ i32, i32 }".to_owned(),
                    operand: r1,
                    bir_ty: BirType::Tuple(vec![BirType::I32, BirType::I32]),
                }
            }
            BirExprKind::IfExpr {
                cond,
                then_expr,
                else_expr,
            } => self.lower_if_expr(cond, then_expr, else_expr, &expr.ty),
            BirExprKind::Block { stmts, tail } => {
                self.lower_block_expr(stmts, tail.as_deref(), &expr.ty)
            }
            BirExprKind::Spawn { body, .. } => {
                self.push_comment("spawn expression lowered sequentially");
                for s in body {
                    if self.is_terminated() {
                        break;
                    }
                    self.lower_stmt(s);
                }
                LoweredVal::unit()
            }
            BirExprKind::UnsafeBlock { body, tail } => {
                self.push_comment("unsafe block expr");
                self.lower_block_expr(body, tail.as_deref(), &expr.ty)
            }
            BirExprKind::Closure { .. } => {
                self.push_comment("closure expr lowered as null fn ptr in direct LLVM backend");
                let llvm_ty = self.m.types.llvm_value_type(&expr.ty);
                LoweredVal {
                    llvm_ty,
                    operand: "zeroinitializer".to_owned(),
                    bir_ty: expr.ty.clone(),
                }
            }
            BirExprKind::ExternalPath(path) => {
                self.push_comment(format!("external path: {path}"));
                let llvm_ty = self.m.types.llvm_value_type(&expr.ty);
                LoweredVal {
                    llvm_ty,
                    operand: "zeroinitializer".to_owned(),
                    bir_ty: expr.ty.clone(),
                }
            }
            BirExprKind::InlineRust { code } => {
                self.push_comment(format!("inline rust expr skipped: {code}"));
                self.m.diagnostics.emit(
                    Diagnostic::warning("inline `rust:` expression skipped by direct LLVM backend")
                        .with_primary_label(expr.span, "Rust-only escape hatch"),
                );
                let llvm_ty = self.m.types.llvm_value_type(&expr.ty);
                LoweredVal {
                    llvm_ty,
                    operand: "zeroinitializer".to_owned(),
                    bir_ty: expr.ty.clone(),
                }
            }
        }
    }

    pub(super) fn lower_lit(&mut self, lit: &BirLit, ty: &BirType) -> LoweredVal {
        match lit {
            BirLit::Unit => LoweredVal::unit(),
            BirLit::Bool(b) => LoweredVal {
                llvm_ty: "i1".to_owned(),
                operand: if *b { "true" } else { "false" }.to_owned(),
                bir_ty: BirType::Bool,
            },
            BirLit::Int(v) => {
                let llvm_ty = if ty.is_integer() {
                    self.m.types.llvm_value_type(ty)
                } else {
                    "i32".to_owned()
                };
                LoweredVal {
                    llvm_ty,
                    operand: v.to_string(),
                    bir_ty: if ty.is_integer() {
                        ty.clone()
                    } else {
                        BirType::I32
                    },
                }
            }
            BirLit::Uint(v) => {
                let llvm_ty = if ty.is_integer() {
                    self.m.types.llvm_value_type(ty)
                } else {
                    "i64".to_owned()
                };
                LoweredVal {
                    llvm_ty,
                    operand: v.to_string(),
                    bir_ty: if ty.is_integer() {
                        ty.clone()
                    } else {
                        BirType::U64
                    },
                }
            }
            BirLit::Float(f) => {
                let is_f32 = matches!(ty, BirType::F32);
                LoweredVal {
                    llvm_ty: if is_f32 { "float" } else { "double" }.to_owned(),
                    operand: format_llvm_float(*f, is_f32),
                    bir_ty: if is_f32 { BirType::F32 } else { BirType::F64 },
                }
            }
            BirLit::Char(ch) => LoweredVal {
                llvm_ty: "i32".to_owned(),
                operand: (*ch as u32).to_string(),
                bir_ty: BirType::Char,
            },
            BirLit::Str(s) => {
                let sym = self.m.strings.intern(s);
                LoweredVal {
                    llvm_ty: "ptr".to_owned(),
                    operand: sym,
                    bir_ty: BirType::Str,
                }
            }
            BirLit::None => {
                let llvm_ty = self.m.types.llvm_value_type(ty);
                LoweredVal {
                    llvm_ty,
                    operand: "zeroinitializer".to_owned(),
                    bir_ty: ty.clone(),
                }
            }
        }
    }

    pub(super) fn lower_local_read(&mut self, id: LocalId, expected_ty: &BirType) -> LoweredVal {
        let Some(storage) = self.locals.get(&id).cloned() else {
            let llvm_ty = self.m.types.llvm_value_type(expected_ty);
            return LoweredVal {
                llvm_ty,
                operand: "zeroinitializer".to_owned(),
                bir_ty: expected_ty.clone(),
            };
        };

        match storage {
            LocalStorage::Alloca {
                ptr_reg,
                val_llvm_ty,
                bir_ty,
                align,
            } => {
                let reg = self.fresh_tmp();
                self.push_inst(format!(
                    "{reg} = load {val_llvm_ty}, ptr {ptr_reg}, align {align}"
                ));
                LoweredVal {
                    llvm_ty: val_llvm_ty,
                    operand: reg,
                    bir_ty,
                }
            }
            LocalStorage::RefParam {
                ptr_reg,
                pointee_bir_ty,
            } => {
                if matches!(expected_ty, BirType::Ref { .. })
                    || matches!(pointee_bir_ty, BirType::Str)
                {
                    LoweredVal {
                        llvm_ty: "ptr".to_owned(),
                        operand: ptr_reg,
                        bir_ty: if matches!(pointee_bir_ty, BirType::Str) {
                            BirType::Str
                        } else {
                            BirType::borrowed(BorrowMode::SharedRef, pointee_bir_ty)
                        },
                    }
                } else {
                    let llvm_ty = self.m.types.llvm_value_type(&pointee_bir_ty);
                    let align = self
                        .m
                        .types
                        .type_align(self.m.module, &pointee_bir_ty)
                        .max(1);
                    let reg = self.fresh_tmp();
                    self.push_inst(format!(
                        "{reg} = load {llvm_ty}, ptr {ptr_reg}, align {align}"
                    ));
                    LoweredVal {
                        llvm_ty,
                        operand: reg,
                        bir_ty: pointee_bir_ty,
                    }
                }
            }
            LocalStorage::Unit => LoweredVal::unit(),
        }
    }

    pub(super) fn lower_borrow_expr(&mut self, inner: &BirExpr, outer_ty: &BirType) -> LoweredVal {
        // Unified `Str` is already a `ptr` to null-terminated bytes.
        if matches!(peel_ref(&inner.ty), BirType::Str) {
            return self.lower_expr(inner);
        }

        if let Some(addr) = self.try_lower_addr(inner) {
            return LoweredVal {
                llvm_ty: "ptr".to_owned(),
                operand: addr,
                bir_ty: outer_ty.clone(),
            };
        }

        // Spill rvalue into an entry alloca and return its address.
        let val = self.lower_expr(inner);
        if val.llvm_ty == "ptr"
            && matches!(inner.ty, BirType::Ref { .. } | BirType::SmartPtr { .. })
        {
            return LoweredVal {
                llvm_ty: "ptr".to_owned(),
                operand: val.operand,
                bir_ty: outer_ty.clone(),
            };
        }
        let align = self.m.types.type_align(self.m.module, &inner.ty).max(1);
        let slot = self.alloc_temp_slot(&val.llvm_ty, align, "borrow.tmp");
        self.push_inst(format!(
            "store {} {}, ptr {slot}, align {align}",
            val.llvm_ty, val.operand
        ));
        LoweredVal {
            llvm_ty: "ptr".to_owned(),
            operand: slot,
            bir_ty: outer_ty.clone(),
        }
    }

    pub(super) fn try_lower_addr(&mut self, expr: &BirExpr) -> Option<String> {
        match &expr.kind {
            BirExprKind::Local(id) => match self.locals.get(id).cloned()? {
                LocalStorage::Alloca {
                    ptr_reg, bir_ty, ..
                } => {
                    // If the local itself holds a `SmartPtr` (e.g. `Box<Node>`), its value is already a heap ptr.
                    if matches!(bir_ty, BirType::SmartPtr { .. }) {
                        let tmp = self.fresh_tmp();
                        self.push_inst(format!("{tmp} = load ptr, ptr {ptr_reg}, align 8"));
                        Some(tmp)
                    } else {
                        Some(ptr_reg)
                    }
                }
                LocalStorage::RefParam { ptr_reg, .. } => Some(ptr_reg),
                LocalStorage::Unit => None,
            },
            BirExprKind::Move(inner) | BirExprKind::Copy(inner) => self.try_lower_addr(inner),
            BirExprKind::Field { base, field } => {
                let base_ptr = self.try_lower_addr(base)?;
                let base_ty = peel_ref_and_smart_ptr(&base.ty);
                let (idx, _, agg_llvm) = self.resolve_field(base_ty, field)?;
                let gep = self.fresh_tmp();
                self.push_inst(format!(
                    "{gep} = getelementptr inbounds {agg_llvm}, ptr {base_ptr}, i32 0, i32 {idx}"
                ));
                Some(gep)
            }
            _ => None,
        }
    }

    pub(super) fn lower_wrap_ptr(&mut self, inner: &BirExpr, outer_ty: &BirType) -> LoweredVal {
        let val = self.lower_expr(inner);
        let size = self.m.types.type_size(self.m.module, &inner.ty).max(1);
        self.m.declare_malloc();
        let ptr_reg = self.fresh_tmp();
        self.push_inst(format!("{ptr_reg} = call ptr @malloc(i64 {size})"));
        if !matches!(inner.ty, BirType::Unit | BirType::Never) {
            let align = self.m.types.type_align(self.m.module, &inner.ty).max(1);
            self.push_inst(format!(
                "store {} {}, ptr {ptr_reg}, align {align}",
                val.llvm_ty, val.operand
            ));
        }
        LoweredVal {
            llvm_ty: "ptr".to_owned(),
            operand: ptr_reg,
            bir_ty: outer_ty.clone(),
        }
    }

    pub(super) fn lower_unwrap_ptr(&mut self, inner: &BirExpr, result_ty: &BirType) -> LoweredVal {
        let ptr_val = self.lower_expr(inner);
        if matches!(result_ty, BirType::Unit | BirType::Never) {
            return LoweredVal::unit();
        }
        let res_llvm = self.m.types.llvm_value_type(result_ty);
        let align = self.m.types.type_align(self.m.module, result_ty).max(1);
        let reg = self.fresh_tmp();
        self.push_inst(format!(
            "{reg} = load {res_llvm}, ptr {}, align {align}",
            ptr_val.operand
        ));
        LoweredVal {
            llvm_ty: res_llvm,
            operand: reg,
            bir_ty: result_ty.clone(),
        }
    }
    pub(super) fn lower_struct_init(
        &mut self,
        struct_id: bag_bir::StructId,
        name: &str,
        fields: &[(String, BirExpr)],
        result_ty: &BirType,
    ) -> LoweredVal {
        let struct_llvm = struct_llvm_name(name);
        let field_order: Vec<(String, BirType)> = self
            .m
            .types
            .find_struct(self.m.module, Some(struct_id), Some(name))
            .map(|s| {
                s.fields
                    .iter()
                    .map(|f| (f.name.clone(), f.ty.clone()))
                    .collect()
            })
            .unwrap_or_default();

        let mut agg = "zeroinitializer".to_owned();
        for (fname, fexpr) in fields {
            let fval = self.lower_expr(fexpr);
            if let Some(idx) = field_order.iter().position(|(n, _)| n == fname) {
                let target_bir = &field_order[idx].1;
                let target_llvm = self.m.types.llvm_value_type(target_bir);
                let coerced = self.coerce_val(fval, &target_llvm, target_bir);
                let next = self.fresh_tmp();
                self.push_inst(format!(
                    "{next} = insertvalue {struct_llvm} {agg}, {target_llvm} {}, {idx}",
                    coerced.operand
                ));
                agg = next;
            }
        }

        LoweredVal {
            llvm_ty: struct_llvm,
            operand: agg,
            bir_ty: result_ty.clone(),
        }
    }

    pub(super) fn lower_enum_init(
        &mut self,
        enum_id: bag_bir::EnumId,
        enum_name: &str,
        variant: &str,
        fields: &[(Option<String>, BirExpr)],
        result_ty: &BirType,
    ) -> LoweredVal {
        let enum_llvm = enum_llvm_name(enum_name);
        let enum_def = self
            .m
            .types
            .find_enum(self.m.module, Some(enum_id), Some(enum_name))
            .cloned();
        let layout = self.m.types.enum_layouts.get(&enum_id).cloned();

        let tag_idx = layout
            .as_ref()
            .and_then(|l| l.variant_indices.get(variant).copied())
            .unwrap_or(0);
        let has_payload = layout.as_ref().is_some_and(|l| l.has_payload);

        if !has_payload {
            let reg = self.fresh_tmp();
            self.push_inst(format!(
                "{reg} = insertvalue {enum_llvm} zeroinitializer, i32 {tag_idx}, 0"
            ));
            return LoweredVal {
                llvm_ty: enum_llvm,
                operand: reg,
                bir_ty: result_ty.clone(),
            };
        }

        let align = self.m.types.type_align(self.m.module, result_ty).max(8);
        let slot = self.alloc_temp_slot(&enum_llvm, align, "enum_tmp");
        self.push_inst(format!(
            "store {enum_llvm} zeroinitializer, ptr {slot}, align {align}"
        ));
        let tag_ptr = self.fresh_tmp();
        self.push_inst(format!(
            "{tag_ptr} = getelementptr inbounds {enum_llvm}, ptr {slot}, i32 0, i32 0"
        ));
        self.push_inst(format!("store i32 {tag_idx}, ptr {tag_ptr}, align 4"));

        if let Some(edef) = enum_def {
            if let Some(vdef) = edef.variants.iter().find(|v| v.name == variant) {
                if !vdef.fields.is_empty() && !fields.is_empty() {
                    let payload_ptr = self.fresh_tmp();
                    self.push_inst(format!(
                        "{payload_ptr} = getelementptr inbounds {enum_llvm}, ptr {slot}, i32 0, i32 1"
                    ));
                    let variant_llvm = enum_variant_llvm_name(&edef.name, &vdef.name);
                    for (pos, (opt_name, fexpr)) in fields.iter().enumerate() {
                        let fval = self.lower_expr(fexpr);
                        let field_idx = opt_name
                            .as_deref()
                            .and_then(|nm| vdef.fields.iter().position(|f| f.name == nm))
                            .unwrap_or(pos);
                        if let Some(fdef) = vdef.fields.get(field_idx) {
                            let f_llvm = self.m.types.llvm_value_type(&fdef.ty);
                            let f_align = self.m.types.type_align(self.m.module, &fdef.ty).max(1);
                            let coerced = self.coerce_val(fval, &f_llvm, &fdef.ty);
                            let f_ptr = self.fresh_tmp();
                            self.push_inst(format!(
                                "{f_ptr} = getelementptr inbounds {variant_llvm}, ptr {payload_ptr}, i32 0, i32 {field_idx}"
                            ));
                            self.push_inst(format!(
                                "store {f_llvm} {}, ptr {f_ptr}, align {f_align}",
                                coerced.operand
                            ));
                        }
                    }
                }
            }
        }

        let loaded = self.fresh_tmp();
        self.push_inst(format!(
            "{loaded} = load {enum_llvm}, ptr {slot}, align {align}"
        ));
        LoweredVal {
            llvm_ty: enum_llvm,
            operand: loaded,
            bir_ty: result_ty.clone(),
        }
    }

    pub(super) fn lower_field_access(
        &mut self,
        base: &BirExpr,
        field: &str,
        result_ty: &BirType,
    ) -> LoweredVal {
        let struct_ty = peel_ref_and_smart_ptr(&base.ty);
        let Some((idx, field_ty, agg_llvm)) = self.resolve_field(struct_ty, field) else {
            let _ = self.lower_expr(base);
            let llvm_ty = self.m.types.llvm_value_type(result_ty);
            return LoweredVal {
                llvm_ty,
                operand: "zeroinitializer".to_owned(),
                bir_ty: result_ty.clone(),
            };
        };

        let field_llvm = self.m.types.llvm_value_type(&field_ty);

        // Prefer GEP + load when base is addressable (e.g. `&self`, `Local`, `Box`).
        if let Some(base_ptr) = self.try_lower_addr(base) {
            let gep = self.fresh_tmp();
            self.push_inst(format!(
                "{gep} = getelementptr inbounds {agg_llvm}, ptr {base_ptr}, i32 0, i32 {idx}"
            ));
            let align = self.m.types.type_align(self.m.module, &field_ty).max(1);
            let reg = self.fresh_tmp();
            self.push_inst(format!(
                "{reg} = load {field_llvm}, ptr {gep}, align {align}"
            ));
            return LoweredVal {
                llvm_ty: field_llvm,
                operand: reg,
                bir_ty: field_ty,
            };
        }

        let base_val = self.lower_expr(base);
        if base_val.llvm_ty == "ptr" {
            let gep = self.fresh_tmp();
            self.push_inst(format!(
                "{gep} = getelementptr inbounds {agg_llvm}, ptr {}, i32 0, i32 {idx}",
                base_val.operand
            ));
            let align = self.m.types.type_align(self.m.module, &field_ty).max(1);
            let reg = self.fresh_tmp();
            self.push_inst(format!(
                "{reg} = load {field_llvm}, ptr {gep}, align {align}"
            ));
            LoweredVal {
                llvm_ty: field_llvm,
                operand: reg,
                bir_ty: field_ty,
            }
        } else {
            let reg = self.fresh_tmp();
            self.push_inst(format!(
                "{reg} = extractvalue {agg_llvm} {}, {idx}",
                base_val.operand
            ));
            LoweredVal {
                llvm_ty: field_llvm,
                operand: reg,
                bir_ty: field_ty,
            }
        }
    }

    pub(super) fn lower_index_access(
        &mut self,
        base: &BirExpr,
        index: &BirExpr,
        result_ty: &BirType,
    ) -> LoweredVal {
        let coll_ty = peel_ref_and_smart_ptr(&base.ty);
        match coll_ty {
            BirType::List(elem_ty) => {
                let elem_ty = elem_ty.as_ref().clone();
                let base_val = self.lower_expr(base);
                let idx_val = self.lower_expr(index);
                let idx64 = self.coerce_val(idx_val, "i64", &BirType::I64);
                let elem_llvm = self.m.types.llvm_value_type(&elem_ty);
                let align = self.m.types.type_align(self.m.module, &elem_ty).max(1);
                let gep = self.emit_list_elem_ptr(
                    &base_val.operand,
                    base_val.llvm_ty == "ptr",
                    &idx64.operand,
                    &elem_llvm,
                );
                let loaded = self.fresh_tmp();
                self.push_inst(format!(
                    "{loaded} = load {elem_llvm}, ptr {gep}, align {align}"
                ));
                LoweredVal {
                    llvm_ty: elem_llvm,
                    operand: loaded,
                    bir_ty: elem_ty,
                }
            }
            BirType::Dict { .. } => {
                let d_val = self.lower_expr(base);
                let k_val = self.lower_expr(index);
                let ret_llvm = self.m.types.llvm_value_type(result_ty);
                let d_ptr = if d_val.llvm_ty == "ptr" {
                    d_val.operand
                } else {
                    let slot = self.alloc_temp_slot("%struct.BagDict", 8, "dict.tmp");
                    self.push_inst(format!(
                        "store %struct.BagDict {}, ptr {slot}, align 8",
                        d_val.operand
                    ));
                    slot
                };
                let sym = format!("bag_dict_get_{}", sanitize_ident(&ret_llvm));
                let decl = format!("declare {ret_llvm} @{sym}(ptr, {})", k_val.llvm_ty);
                self.m.declare_extern(&sym, &decl);
                let reg = self.fresh_tmp();
                self.push_inst(format!(
                    "{reg} = call {ret_llvm} @{sym}(ptr {d_ptr}, {} {})",
                    k_val.llvm_ty, k_val.operand
                ));
                LoweredVal {
                    llvm_ty: ret_llvm,
                    operand: reg,
                    bir_ty: result_ty.clone(),
                }
            }
            _ => {
                let _ = self.lower_expr(base);
                let _ = self.lower_expr(index);
                let llvm_ty = self.m.types.llvm_value_type(result_ty);
                LoweredVal {
                    llvm_ty,
                    operand: "zeroinitializer".to_owned(),
                    bir_ty: result_ty.clone(),
                }
            }
        }
    }

    pub(super) fn lower_tuple(&mut self, elems: &[BirExpr], result_ty: &BirType) -> LoweredVal {
        let tup_llvm = self.m.types.llvm_value_type(result_ty);
        if elems.is_empty() {
            return LoweredVal::unit();
        }
        let mut agg = "undef".to_owned();
        for (idx, e) in elems.iter().enumerate() {
            let v = self.lower_expr(e);
            let next = self.fresh_tmp();
            self.push_inst(format!(
                "{next} = insertvalue {tup_llvm} {agg}, {} {}, {idx}",
                v.llvm_ty, v.operand
            ));
            agg = next;
        }
        LoweredVal {
            llvm_ty: tup_llvm,
            operand: agg,
            bir_ty: result_ty.clone(),
        }
    }

    pub(super) fn lower_list(&mut self, elems: &[BirExpr], result_ty: &BirType) -> LoweredVal {
        let elem_ty = match result_ty {
            BirType::List(inner) => inner.as_ref().clone(),
            _ => elems.first().map(|e| e.ty.clone()).unwrap_or(BirType::I32),
        };
        let len = elems.len();
        let elem_size = self.m.types.type_size(self.m.module, &elem_ty).max(1);
        let elem_llvm = self.m.types.llvm_value_type(&elem_ty);
        let elem_align = self.m.types.type_align(self.m.module, &elem_ty).max(1);

        let data_ptr = if len == 0 {
            "null".to_owned()
        } else {
            self.m.declare_malloc();
            let alloc_bytes = len * elem_size;
            let buf = self.fresh_tmp();
            self.push_inst(format!("{buf} = call ptr @malloc(i64 {alloc_bytes})"));
            for (idx, e) in elems.iter().enumerate() {
                let v = self.lower_expr(e);
                let coerced = self.coerce_val(v, &elem_llvm, &elem_ty);
                let gep = self.fresh_tmp();
                self.push_inst(format!(
                    "{gep} = getelementptr inbounds {elem_llvm}, ptr {buf}, i64 {idx}"
                ));
                self.push_inst(format!(
                    "store {elem_llvm} {}, ptr {gep}, align {elem_align}",
                    coerced.operand
                ));
            }
            buf
        };

        let r0 = self.fresh_tmp();
        let r1 = self.fresh_tmp();
        let r2 = self.fresh_tmp();
        self.push_inst(format!(
            "{r0} = insertvalue %struct.BagList zeroinitializer, ptr {data_ptr}, 0"
        ));
        self.push_inst(format!(
            "{r1} = insertvalue %struct.BagList {r0}, i64 {len}, 1"
        ));
        self.push_inst(format!(
            "{r2} = insertvalue %struct.BagList {r1}, i64 {len}, 2"
        ));
        LoweredVal {
            llvm_ty: "%struct.BagList".to_owned(),
            operand: r2,
            bir_ty: result_ty.clone(),
        }
    }

    pub(super) fn lower_dict(
        &mut self,
        entries: &[(BirExpr, BirExpr)],
        result_ty: &BirType,
    ) -> LoweredVal {
        let len = entries.len();
        let slot = self.alloc_temp_slot("%struct.BagDict", 8, "dict.init");
        self.push_inst(format!(
            "store %struct.BagDict zeroinitializer, ptr {slot}, align 8"
        ));
        for (k, v) in entries {
            let kv = self.lower_expr(k);
            let vv = self.lower_expr(v);
            let sym = format!(
                "bag_dict_set_{}_{}",
                sanitize_ident(&kv.llvm_ty),
                sanitize_ident(&vv.llvm_ty)
            );
            let decl = format!("declare void @{sym}(ptr, {}, {})", kv.llvm_ty, vv.llvm_ty);
            self.m.declare_extern(&sym, &decl);
            self.push_inst(format!(
                "call void @{sym}(ptr {slot}, {} {}, {} {})",
                kv.llvm_ty, kv.operand, vv.llvm_ty, vv.operand
            ));
        }
        let len_ptr = self.fresh_tmp();
        self.push_inst(format!(
            "{len_ptr} = getelementptr inbounds %struct.BagDict, ptr {slot}, i32 0, i32 1"
        ));
        self.push_inst(format!("store i64 {len}, ptr {len_ptr}, align 8"));
        let loaded = self.fresh_tmp();
        self.push_inst(format!(
            "{loaded} = load %struct.BagDict, ptr {slot}, align 8"
        ));
        LoweredVal {
            llvm_ty: "%struct.BagDict".to_owned(),
            operand: loaded,
            bir_ty: result_ty.clone(),
        }
    }

    pub(super) fn lower_format(&mut self, parts: &[BirFormatPart]) -> LoweredVal {
        let mut fmt = String::new();
        let mut fmt_args: Vec<(String, String)> = Vec::new();
        for part in parts {
            match part {
                BirFormatPart::Literal(s) => {
                    for ch in s.chars() {
                        if ch == '%' {
                            fmt.push_str("%%");
                        } else {
                            fmt.push(ch);
                        }
                    }
                }
                BirFormatPart::Expr { expr, .. } => {
                    let v = self.lower_expr(expr);
                    if self.is_terminated() {
                        return undef_str();
                    }
                    let (spec, promoted) = self.promote_for_printf(v);
                    fmt.push_str(spec);
                    fmt_args.push(promoted);
                }
            }
        }

        if self.is_terminated() {
            return undef_str();
        }

        // Two-pass `snprintf`: measure with a null buffer, then allocate
        // exactly `max(n, 0) + 1` bytes and format for real. The format
        // string and lowered arguments are reused for both calls.
        self.m.declare_malloc();
        self.m.declare_snprintf();
        let fmt_sym = self.m.strings.intern(&fmt);
        let tail_args: String = fmt_args
            .iter()
            .map(|(ty, op)| format!(", {ty} {op}"))
            .collect();

        let n_reg = self.fresh_tmp();
        self.push_inst(format!(
            "{n_reg} = call i32 (ptr, i64, ptr, ...) @snprintf(ptr null, i64 0, ptr {fmt_sym}{tail_args})"
        ));
        let is_neg = self.fresh_tmp();
        let n_clamped = self.fresh_tmp();
        let n_wide = self.fresh_tmp();
        let size = self.fresh_tmp();
        self.push_inst(format!("{is_neg} = icmp slt i32 {n_reg}, 0"));
        self.push_inst(format!(
            "{n_clamped} = select i1 {is_neg}, i32 0, i32 {n_reg}"
        ));
        self.push_inst(format!("{n_wide} = zext i32 {n_clamped} to i64"));
        self.push_inst(format!("{size} = add i64 {n_wide}, 1"));

        let buf = self.fresh_tmp();
        self.push_inst(format!("{buf} = call ptr @malloc(i64 {size})"));
        let is_null = self.fresh_tmp();
        self.push_inst(format!("{is_null} = icmp eq ptr {buf}, null"));
        let ok_bb = self.fresh_bb("fmt.ok");
        let oom_bb = self.fresh_bb("fmt.oom");
        self.push_term(format!("br i1 {is_null}, label %{oom_bb}, label %{ok_bb}"));
        self.emit_trap_block(oom_bb);
        self.start_bb(ok_bb);

        // Guarantee NUL-termination even if both snprintf calls fail.
        self.push_inst(format!("store i8 0, ptr {buf}, align 1"));
        let written = self.fresh_tmp();
        self.push_inst(format!(
            "{written} = call i32 (ptr, i64, ptr, ...) @snprintf(ptr {buf}, i64 {size}, ptr {fmt_sym}{tail_args})"
        ));
        LoweredVal {
            llvm_ty: "ptr".to_owned(),
            operand: buf,
            bir_ty: BirType::Str,
        }
    }

    pub(super) fn lower_some(&mut self, inner: &BirExpr, result_ty: &BirType) -> LoweredVal {
        let val = self.lower_expr(inner);
        let opt_llvm = self.m.types.llvm_value_type(result_ty);
        let inner_bir = match result_ty {
            BirType::Option(i) => i.as_ref().clone(),
            _ => inner.ty.clone(),
        };
        let inner_llvm = self.m.types.llvm_value_type(&inner_bir);
        let coerced = self.coerce_val(val, &inner_llvm, &inner_bir);
        let r0 = self.fresh_tmp();
        let r1 = self.fresh_tmp();
        self.push_inst(format!(
            "{r0} = insertvalue {opt_llvm} zeroinitializer, i1 true, 0"
        ));
        self.push_inst(format!(
            "{r1} = insertvalue {opt_llvm} {r0}, {inner_llvm} {}, 1",
            coerced.operand
        ));
        LoweredVal {
            llvm_ty: opt_llvm,
            operand: r1,
            bir_ty: result_ty.clone(),
        }
    }

    pub(super) fn lower_result_ctor(
        &mut self,
        is_ok: bool,
        inner: &BirExpr,
        result_ty: &BirType,
    ) -> LoweredVal {
        let val = self.lower_expr(inner);
        let res_llvm = self.m.types.llvm_value_type(result_ty);
        let (target_bir, field_idx) = match result_ty {
            BirType::Result { ok, err } => {
                if is_ok {
                    (ok.as_ref().clone(), 1usize)
                } else {
                    (err.as_ref().clone(), 2usize)
                }
            }
            _ => (inner.ty.clone(), if is_ok { 1 } else { 2 }),
        };
        let target_llvm = self.m.types.llvm_value_type(&target_bir);
        let coerced = self.coerce_val(val, &target_llvm, &target_bir);
        let tag_str = if is_ok { "true" } else { "false" };
        let r0 = self.fresh_tmp();
        self.push_inst(format!(
            "{r0} = insertvalue {res_llvm} zeroinitializer, i1 {tag_str}, 0"
        ));
        if matches!(target_bir, BirType::Unit | BirType::Never) {
            return LoweredVal {
                llvm_ty: res_llvm,
                operand: r0,
                bir_ty: result_ty.clone(),
            };
        }
        let r1 = self.fresh_tmp();
        self.push_inst(format!(
            "{r1} = insertvalue {res_llvm} {r0}, {target_llvm} {}, {field_idx}",
            coerced.operand
        ));
        LoweredVal {
            llvm_ty: res_llvm,
            operand: r1,
            bir_ty: result_ty.clone(),
        }
    }

    pub(super) fn lower_try_propagate(
        &mut self,
        inner: &BirExpr,
        result_ty: &BirType,
    ) -> LoweredVal {
        let res_val = self.lower_expr(inner);
        let (ok_bir, err_bir) = match &inner.ty {
            BirType::Result { ok, err } => (ok.as_ref().clone(), err.as_ref().clone()),
            _ => (result_ty.clone(), BirType::I32),
        };
        let res_llvm = res_val.llvm_ty.clone();
        let is_ok = self.fresh_tmp();
        self.push_inst(format!(
            "{is_ok} = extractvalue {res_llvm} {}, 0",
            res_val.operand
        ));

        let ok_bb = self.fresh_bb("try.ok");
        let err_bb = self.fresh_bb("try.err");
        self.push_term(format!("br i1 {is_ok}, label %{ok_bb}, label %{err_bb}"));

        // Error propagation path
        self.start_bb(err_bb);
        let err_llvm = self.m.types.llvm_value_type(&err_bir);
        let err_payload = self.fresh_tmp();
        self.push_inst(format!(
            "{err_payload} = extractvalue {res_llvm} {}, 2",
            res_val.operand
        ));
        self.emit_error_exit(LoweredVal {
            llvm_ty: err_llvm,
            operand: err_payload,
            bir_ty: err_bir,
        });

        // Happy path
        self.start_bb(ok_bb);
        if matches!(ok_bir, BirType::Unit | BirType::Never) {
            LoweredVal::unit()
        } else {
            let ok_llvm = self.m.types.llvm_value_type(&ok_bir);
            let ok_payload = self.fresh_tmp();
            self.push_inst(format!(
                "{ok_payload} = extractvalue {res_llvm} {}, 1",
                res_val.operand
            ));
            LoweredVal {
                llvm_ty: ok_llvm,
                operand: ok_payload,
                bir_ty: ok_bir,
            }
        }
    }

    pub(super) fn lower_if_expr(
        &mut self,
        cond: &BirExpr,
        then_expr: &BirExpr,
        else_expr: &BirExpr,
        result_ty: &BirType,
    ) -> LoweredVal {
        let cval = self.lower_cond(cond);
        let then_bb = self.fresh_bb("ifexpr.then");
        let else_bb = self.fresh_bb("ifexpr.else");
        let merge_bb = self.fresh_bb("ifexpr.merge");
        let res_llvm = self.m.types.llvm_value_type(result_ty);

        self.push_term(format!(
            "br i1 {}, label %{then_bb}, label %{else_bb}",
            cval.operand
        ));

        self.start_bb(then_bb);
        let tv = self.lower_expr(then_expr);
        let tv = self.coerce_val(tv, &res_llvm, result_ty);
        let then_end = self.cur_label();
        let then_falls = !self.is_terminated();
        if then_falls {
            self.push_term(format!("br label %{merge_bb}"));
        }

        self.start_bb(else_bb);
        let ev = self.lower_expr(else_expr);
        let ev = self.coerce_val(ev, &res_llvm, result_ty);
        let else_end = self.cur_label();
        let else_falls = !self.is_terminated();
        if else_falls {
            self.push_term(format!("br label %{merge_bb}"));
        }

        if !then_falls && !else_falls {
            return LoweredVal {
                llvm_ty: res_llvm,
                operand: "undef".to_owned(),
                bir_ty: result_ty.clone(),
            };
        }

        self.start_bb(merge_bb);
        if matches!(result_ty, BirType::Unit | BirType::Never) {
            return LoweredVal::unit();
        }
        let phi_reg = self.fresh_tmp();
        match (then_falls, else_falls) {
            (true, true) => {
                self.push_inst(format!(
                    "{phi_reg} = phi {res_llvm} [ {}, %{then_end} ], [ {}, %{else_end} ]",
                    tv.operand, ev.operand
                ));
            }
            (true, false) => {
                self.push_inst(format!(
                    "{phi_reg} = phi {res_llvm} [ {}, %{then_end} ]",
                    tv.operand
                ));
            }
            (false, true) => {
                self.push_inst(format!(
                    "{phi_reg} = phi {res_llvm} [ {}, %{else_end} ]",
                    ev.operand
                ));
            }
            (false, false) => unreachable!(),
        }
        LoweredVal {
            llvm_ty: res_llvm,
            operand: phi_reg,
            bir_ty: result_ty.clone(),
        }
    }

    pub(super) fn lower_block_expr(
        &mut self,
        stmts: &[BirStmt],
        tail: Option<&BirExpr>,
        result_ty: &BirType,
    ) -> LoweredVal {
        // A `Result`-typed block (used by `try`/`except` lowering) catches `?` / `raise`
        // via a local `try_stack` exit instead of returning from the enclosing function.
        if let BirType::Result { ok, err } = result_ty {
            let res_llvm = self.m.types.llvm_value_type(result_ty);
            let align = self.m.types.type_align(self.m.module, result_ty).max(1);
            let slot = self.alloc_temp_slot(&res_llvm, align, "try.res");
            let exit_bb = self.fresh_bb("try.exit");

            self.try_stack.push(TryTarget {
                result_slot: slot.clone(),
                result_llvm_ty: res_llvm.clone(),
                ok_bir_ty: ok.as_ref().clone(),
                err_bir_ty: err.as_ref().clone(),
                exit_bb: exit_bb.clone(),
            });

            for s in stmts {
                if self.is_terminated() {
                    break;
                }
                self.lower_stmt(s);
            }
            if !self.is_terminated() {
                let tail_val = match tail {
                    Some(t) => self.lower_expr(t),
                    None => {
                        let r0 = self.fresh_tmp();
                        self.push_inst(format!(
                            "{r0} = insertvalue {res_llvm} zeroinitializer, i1 true, 0"
                        ));
                        LoweredVal {
                            llvm_ty: res_llvm.clone(),
                            operand: r0,
                            bir_ty: result_ty.clone(),
                        }
                    }
                };
                let coerced = self.coerce_val(tail_val, &res_llvm, result_ty);
                self.push_inst(format!(
                    "store {res_llvm} {}, ptr {slot}, align {align}",
                    coerced.operand
                ));
                self.push_term(format!("br label %{exit_bb}"));
            }

            self.try_stack.pop();
            self.start_bb(exit_bb);
            let loaded = self.fresh_tmp();
            self.push_inst(format!(
                "{loaded} = load {res_llvm}, ptr {slot}, align {align}"
            ));
            return LoweredVal {
                llvm_ty: res_llvm,
                operand: loaded,
                bir_ty: result_ty.clone(),
            };
        }

        for s in stmts {
            if self.is_terminated() {
                break;
            }
            self.lower_stmt(s);
        }
        if !self.is_terminated() {
            if let Some(t) = tail {
                return self.lower_expr(t);
            }
        }
        LoweredVal::unit()
    }

    pub(super) fn coerce_val(
        &mut self,
        val: LoweredVal,
        target_llvm: &str,
        target_bir: &BirType,
    ) -> LoweredVal {
        if val.llvm_ty == target_llvm {
            return val;
        }
        if target_llvm == "{}" || target_llvm == "void" {
            return LoweredVal::unit();
        }
        if val.operand == "zeroinitializer" || val.operand == "undef" {
            return LoweredVal {
                llvm_ty: target_llvm.to_owned(),
                operand: val.operand,
                bir_ty: target_bir.clone(),
            };
        }

        // Integer-to-integer conversions (`sext`, `zext`, `trunc`, `icmp ne 0`)
        if let (Some(src_bits), Some(dst_bits)) = (
            TypeContext::int_bit_width(&val.bir_ty),
            TypeContext::int_bit_width(target_bir),
        ) {
            let tmp = self.fresh_tmp();
            if dst_bits == 1 {
                self.push_inst(format!(
                    "{tmp} = icmp ne {} {}, 0",
                    val.llvm_ty, val.operand
                ));
            } else if src_bits < dst_bits {
                let op = if TypeContext::is_signed_int(&val.bir_ty) {
                    "sext"
                } else {
                    "zext"
                };
                self.push_inst(format!(
                    "{tmp} = {op} {} {} to {target_llvm}",
                    val.llvm_ty, val.operand
                ));
            } else if src_bits > dst_bits {
                self.push_inst(format!(
                    "{tmp} = trunc {} {} to {target_llvm}",
                    val.llvm_ty, val.operand
                ));
            } else {
                return LoweredVal {
                    llvm_ty: target_llvm.to_owned(),
                    operand: val.operand,
                    bir_ty: target_bir.clone(),
                };
            }
            return LoweredVal {
                llvm_ty: target_llvm.to_owned(),
                operand: tmp,
                bir_ty: target_bir.clone(),
            };
        }

        // Float-to-float conversions
        if TypeContext::is_float(&val.bir_ty) && TypeContext::is_float(target_bir) {
            let tmp = self.fresh_tmp();
            let op = if target_llvm == "double" {
                "fpext"
            } else {
                "fptrunc"
            };
            self.push_inst(format!(
                "{tmp} = {op} {} {} to {target_llvm}",
                val.llvm_ty, val.operand
            ));
            return LoweredVal {
                llvm_ty: target_llvm.to_owned(),
                operand: tmp,
                bir_ty: target_bir.clone(),
            };
        }

        // Int-to-float
        if TypeContext::int_bit_width(&val.bir_ty).is_some() && TypeContext::is_float(target_bir) {
            let tmp = self.fresh_tmp();
            let op = if TypeContext::is_signed_int(&val.bir_ty) {
                "sitofp"
            } else {
                "uitofp"
            };
            self.push_inst(format!(
                "{tmp} = {op} {} {} to {target_llvm}",
                val.llvm_ty, val.operand
            ));
            return LoweredVal {
                llvm_ty: target_llvm.to_owned(),
                operand: tmp,
                bir_ty: target_bir.clone(),
            };
        }

        // Float-to-int
        if TypeContext::is_float(&val.bir_ty) && TypeContext::int_bit_width(target_bir).is_some() {
            let tmp = self.fresh_tmp();
            let op = if TypeContext::is_signed_int(target_bir) {
                "fptosi"
            } else {
                "fptoui"
            };
            self.push_inst(format!(
                "{tmp} = {op} {} {} to {target_llvm}",
                val.llvm_ty, val.operand
            ));
            return LoweredVal {
                llvm_ty: target_llvm.to_owned(),
                operand: tmp,
                bir_ty: target_bir.clone(),
            };
        }

        // Auto-dereference `ptr` to expected aggregate/scalar value
        if val.llvm_ty == "ptr" && target_llvm != "ptr" {
            let align = self.m.types.type_align(self.m.module, target_bir).max(1);
            let tmp = self.fresh_tmp();
            self.push_inst(format!(
                "{tmp} = load {target_llvm}, ptr {}, align {align}",
                val.operand
            ));
            return LoweredVal {
                llvm_ty: target_llvm.to_owned(),
                operand: tmp,
                bir_ty: target_bir.clone(),
            };
        }

        // Generic fallback: zeroinitializer of target type
        LoweredVal {
            llvm_ty: target_llvm.to_owned(),
            operand: "zeroinitializer".to_owned(),
            bir_ty: target_bir.clone(),
        }
    }
}

fn undef_str() -> LoweredVal {
    LoweredVal {
        llvm_ty: "ptr".to_owned(),
        operand: "undef".to_owned(),
        bir_ty: BirType::Str,
    }
}
