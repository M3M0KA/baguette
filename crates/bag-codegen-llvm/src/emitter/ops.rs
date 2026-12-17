use super::*;

impl<'m, 'a> FnEmitter<'m, 'a> {
    pub(super) fn lower_unary(
        &mut self,
        op: BirUnaryOp,
        operand: &BirExpr,
        result_ty: &BirType,
    ) -> LoweredVal {
        let val = self.lower_expr(operand);
        let tmp = self.fresh_tmp();
        match op {
            BirUnaryOp::Neg => {
                if TypeContext::is_float(&val.bir_ty) {
                    self.push_inst(format!("{tmp} = fneg {} {}", val.llvm_ty, val.operand));
                } else {
                    self.push_inst(format!("{tmp} = sub {} 0, {}", val.llvm_ty, val.operand));
                }
                LoweredVal {
                    llvm_ty: val.llvm_ty,
                    operand: tmp,
                    bir_ty: result_ty.clone(),
                }
            }
            BirUnaryOp::Not => {
                if val.llvm_ty == "i1" {
                    self.push_inst(format!("{tmp} = xor i1 {}, true", val.operand));
                } else {
                    self.push_inst(format!("{tmp} = xor {} {}, -1", val.llvm_ty, val.operand));
                }
                LoweredVal {
                    llvm_ty: val.llvm_ty,
                    operand: tmp,
                    bir_ty: result_ty.clone(),
                }
            }
            BirUnaryOp::BitNot => {
                self.push_inst(format!("{tmp} = xor {} {}, -1", val.llvm_ty, val.operand));
                LoweredVal {
                    llvm_ty: val.llvm_ty,
                    operand: tmp,
                    bir_ty: result_ty.clone(),
                }
            }
        }
    }

    pub(super) fn lower_binary(
        &mut self,
        op: BirBinOp,
        lhs: &BirExpr,
        rhs: &BirExpr,
        result_ty: &BirType,
    ) -> LoweredVal {
        // Short-circuit boolean `&&` and `||` with SSA `phi`.
        if matches!(op, BirBinOp::And | BirBinOp::Or) {
            return self.lower_short_circuit(op, lhs, rhs);
        }

        let lval = self.lower_expr(lhs);
        let rval = self.lower_expr(rhs);
        let rval = if lval.llvm_ty != rval.llvm_ty {
            self.coerce_val(rval, &lval.llvm_ty, &lval.bir_ty)
        } else {
            rval
        };
        self.emit_binary_op(op, lval, rval, result_ty)
    }

    pub(super) fn lower_short_circuit(
        &mut self,
        op: BirBinOp,
        lhs: &BirExpr,
        rhs: &BirExpr,
    ) -> LoweredVal {
        let lval = self.lower_cond(lhs);
        let lhs_end_bb = self.cur_label();
        let rhs_bb = self.fresh_bb("logic.rhs");
        let merge_bb = self.fresh_bb("logic.merge");

        match op {
            BirBinOp::And => {
                self.push_term(format!(
                    "br i1 {}, label %{rhs_bb}, label %{merge_bb}",
                    lval.operand
                ));
            }
            BirBinOp::Or => {
                self.push_term(format!(
                    "br i1 {}, label %{merge_bb}, label %{rhs_bb}",
                    lval.operand
                ));
            }
            _ => unreachable!(),
        }

        self.start_bb(rhs_bb);
        let rval = self.lower_cond(rhs);
        let rhs_end_bb = self.cur_label();
        let rhs_falls = !self.is_terminated();
        if rhs_falls {
            self.push_term(format!("br label %{merge_bb}"));
        }

        self.start_bb(merge_bb);
        let short_const = if op == BirBinOp::And { "false" } else { "true" };
        let res = self.fresh_tmp();
        if rhs_falls {
            self.push_inst(format!(
                "{res} = phi i1 [ {short_const}, %{lhs_end_bb} ], [ {}, %{rhs_end_bb} ]",
                rval.operand
            ));
        } else {
            self.push_inst(format!("{res} = phi i1 [ {short_const}, %{lhs_end_bb} ]"));
        }
        LoweredVal {
            llvm_ty: "i1".to_owned(),
            operand: res,
            bir_ty: BirType::Bool,
        }
    }

    pub(super) fn emit_binary_op(
        &mut self,
        op: BirBinOp,
        lhs: LoweredVal,
        rhs: LoweredVal,
        result_ty: &BirType,
    ) -> LoweredVal {
        let is_cmp = matches!(
            op,
            BirBinOp::Eq | BirBinOp::Ne | BirBinOp::Lt | BirBinOp::Le | BirBinOp::Gt | BirBinOp::Ge
        );
        if lhs.bir_ty == BirType::Str && is_cmp {
            return self.emit_str_cmp(op, &lhs, &rhs);
        }
        match op {
            BirBinOp::Pow => self.emit_pow(&lhs, &rhs, result_ty),
            BirBinOp::FloorDiv => self.emit_floor_div(&lhs, &rhs, result_ty),
            _ if is_cmp => self.emit_cmp(op, &lhs, &rhs),
            _ => self.emit_arith_or_bitop(op, &lhs, &rhs, result_ty),
        }
    }

    /// Traps (`abort`) on division by zero and on signed `INT_MIN / -1`
    /// overflow, both of which are undefined behavior for LLVM `sdiv`/`srem`
    /// (and, for zero, `udiv`/`urem`). Leaves the builder in the safe block.
    fn emit_int_div_guard(&mut self, ty: &str, lhs: &str, rhs: &str, is_unsigned: bool) {
        if self.is_terminated() {
            return;
        }
        let is_zero = self.fresh_tmp();
        self.push_inst(format!("{is_zero} = icmp eq {ty} {rhs}, 0"));

        let bits = ty
            .strip_prefix('i')
            .and_then(|b| b.parse::<u32>().ok())
            .filter(|b| (1..=128).contains(b));
        let trap_cond = match bits {
            Some(bits) if !is_unsigned && bits > 1 => {
                let int_min = (1i128 << (bits - 1)).wrapping_neg();
                let is_min = self.fresh_tmp();
                let is_neg_one = self.fresh_tmp();
                let overflow = self.fresh_tmp();
                let combined = self.fresh_tmp();
                self.push_inst(format!("{is_min} = icmp eq {ty} {lhs}, {int_min}"));
                self.push_inst(format!("{is_neg_one} = icmp eq {ty} {rhs}, -1"));
                self.push_inst(format!("{overflow} = and i1 {is_min}, {is_neg_one}"));
                self.push_inst(format!("{combined} = or i1 {is_zero}, {overflow}"));
                combined
            }
            _ => is_zero,
        };

        let trap_bb = self.fresh_bb("div.trap");
        let ok_bb = self.fresh_bb("div.ok");
        self.push_term(format!(
            "br i1 {trap_cond}, label %{trap_bb}, label %{ok_bb}"
        ));
        self.emit_trap_block(trap_bb);
        self.start_bb(ok_bb);
    }

    fn emit_str_cmp(&mut self, op: BirBinOp, lhs: &LoweredVal, rhs: &LoweredVal) -> LoweredVal {
        self.m.declare_strcmp();
        let cmp_i32 = self.fresh_tmp();
        self.push_inst(format!(
            "{cmp_i32} = call i32 @strcmp(ptr {}, ptr {})",
            lhs.operand, rhs.operand
        ));
        let pred = match op {
            BirBinOp::Eq => "eq",
            BirBinOp::Ne => "ne",
            BirBinOp::Lt => "slt",
            BirBinOp::Le => "sle",
            BirBinOp::Gt => "sgt",
            _ => "sge",
        };
        let res = self.fresh_tmp();
        self.push_inst(format!("{res} = icmp {pred} i32 {cmp_i32}, 0"));
        LoweredVal {
            llvm_ty: "i1".to_owned(),
            operand: res,
            bir_ty: BirType::Bool,
        }
    }

    /// Power (`**`) via LLVM math intrinsics; integers round-trip through `double`.
    fn emit_pow(&mut self, lhs: &LoweredVal, rhs: &LoweredVal, result_ty: &BirType) -> LoweredVal {
        let ty = &lhs.llvm_ty;
        let res = self.fresh_tmp();
        if TypeContext::is_float(&lhs.bir_ty) {
            if ty == "float" {
                self.m.declare_pow_f32();
                self.push_inst(format!(
                    "{res} = call float @llvm.pow.f32(float {}, float {})",
                    lhs.operand, rhs.operand
                ));
            } else {
                self.m.declare_pow_f64();
                self.push_inst(format!(
                    "{res} = call double @llvm.pow.f64(double {}, double {})",
                    lhs.operand, rhs.operand
                ));
            }
        } else {
            let is_unsigned =
                TypeContext::is_unsigned_int(&lhs.bir_ty) || lhs.bir_ty == BirType::Bool;
            self.m.declare_pow_f64();
            let lf = self.fresh_tmp();
            let rf = self.fresh_tmp();
            let pow_f = self.fresh_tmp();
            let to_fp = if is_unsigned { "uitofp" } else { "sitofp" };
            let from_fp = if is_unsigned { "fptoui" } else { "fptosi" };
            self.push_inst(format!("{lf} = {to_fp} {ty} {} to double", lhs.operand));
            self.push_inst(format!("{rf} = {to_fp} {ty} {} to double", rhs.operand));
            self.push_inst(format!(
                "{pow_f} = call double @llvm.pow.f64(double {lf}, double {rf})"
            ));
            self.push_inst(format!("{res} = {from_fp} double {pow_f} to {ty}"));
        }
        LoweredVal {
            llvm_ty: ty.clone(),
            operand: res,
            bir_ty: result_ty.clone(),
        }
    }

    /// Floor division (`//`): `floor(fdiv)` for floats, Python-style rounding
    /// toward negative infinity for signed integers.
    fn emit_floor_div(
        &mut self,
        lhs: &LoweredVal,
        rhs: &LoweredVal,
        result_ty: &BirType,
    ) -> LoweredVal {
        let ty = lhs.llvm_ty.clone();
        let res = if TypeContext::is_float(&lhs.bir_ty) {
            let q = self.fresh_tmp();
            let res = self.fresh_tmp();
            self.push_inst(format!("{q} = fdiv {ty} {}, {}", lhs.operand, rhs.operand));
            if ty == "float" {
                self.m.declare_floor_f32();
                self.push_inst(format!("{res} = call float @llvm.floor.f32(float {q})"));
            } else {
                self.m.declare_floor_f64();
                self.push_inst(format!("{res} = call double @llvm.floor.f64(double {q})"));
            }
            res
        } else if TypeContext::is_unsigned_int(&lhs.bir_ty) || lhs.bir_ty == BirType::Bool {
            self.emit_int_div_guard(&ty, &lhs.operand, &rhs.operand, true);
            let res = self.fresh_tmp();
            self.push_inst(format!(
                "{res} = udiv {ty} {}, {}",
                lhs.operand, rhs.operand
            ));
            res
        } else {
            // q = a / b; r = a % b; if r != 0 && (a ^ b) < 0 { q - 1 } else { q }
            self.emit_int_div_guard(&ty, &lhs.operand, &rhs.operand, false);
            let q = self.fresh_tmp();
            let r = self.fresh_tmp();
            let r_nz = self.fresh_tmp();
            let xored = self.fresh_tmp();
            let diff_sign = self.fresh_tmp();
            let adjust = self.fresh_tmp();
            let q_minus = self.fresh_tmp();
            let res = self.fresh_tmp();
            self.push_inst(format!("{q} = sdiv {ty} {}, {}", lhs.operand, rhs.operand));
            self.push_inst(format!("{r} = srem {ty} {}, {}", lhs.operand, rhs.operand));
            self.push_inst(format!("{r_nz} = icmp ne {ty} {r}, 0"));
            self.push_inst(format!(
                "{xored} = xor {ty} {}, {}",
                lhs.operand, rhs.operand
            ));
            self.push_inst(format!("{diff_sign} = icmp slt {ty} {xored}, 0"));
            self.push_inst(format!("{adjust} = and i1 {r_nz}, {diff_sign}"));
            self.push_inst(format!("{q_minus} = sub {ty} {q}, 1"));
            self.push_inst(format!(
                "{res} = select i1 {adjust}, {ty} {q_minus}, {ty} {q}"
            ));
            res
        };
        LoweredVal {
            llvm_ty: ty,
            operand: res,
            bir_ty: result_ty.clone(),
        }
    }

    fn emit_cmp(&mut self, op: BirBinOp, lhs: &LoweredVal, rhs: &LoweredVal) -> LoweredVal {
        let ty = &lhs.llvm_ty;
        let res = self.fresh_tmp();
        if TypeContext::is_float(&lhs.bir_ty) {
            let pred = match op {
                BirBinOp::Eq => "oeq",
                BirBinOp::Ne => "one",
                BirBinOp::Lt => "olt",
                BirBinOp::Le => "ole",
                BirBinOp::Gt => "ogt",
                _ => "oge",
            };
            self.push_inst(format!(
                "{res} = fcmp {pred} {ty} {}, {}",
                lhs.operand, rhs.operand
            ));
        } else {
            let is_unsigned =
                TypeContext::is_unsigned_int(&lhs.bir_ty) || lhs.bir_ty == BirType::Bool;
            let pred = match (op, is_unsigned) {
                (BirBinOp::Eq, _) => "eq",
                (BirBinOp::Ne, _) => "ne",
                (BirBinOp::Lt, false) => "slt",
                (BirBinOp::Le, false) => "sle",
                (BirBinOp::Gt, false) => "sgt",
                (BirBinOp::Ge, false) => "sge",
                (BirBinOp::Lt, true) => "ult",
                (BirBinOp::Le, true) => "ule",
                (BirBinOp::Gt, true) => "ugt",
                _ => "uge",
            };
            self.push_inst(format!(
                "{res} = icmp {pred} {ty} {}, {}",
                lhs.operand, rhs.operand
            ));
        }
        LoweredVal {
            llvm_ty: "i1".to_owned(),
            operand: res,
            bir_ty: BirType::Bool,
        }
    }

    /// Standard arithmetic and bitwise operators. Integer `/` and `%` are
    /// guarded against division by zero and `INT_MIN / -1`.
    fn emit_arith_or_bitop(
        &mut self,
        op: BirBinOp,
        lhs: &LoweredVal,
        rhs: &LoweredVal,
        result_ty: &BirType,
    ) -> LoweredVal {
        let ty = &lhs.llvm_ty;
        let is_float = TypeContext::is_float(&lhs.bir_ty);
        let is_unsigned = TypeContext::is_unsigned_int(&lhs.bir_ty) || lhs.bir_ty == BirType::Bool;
        let mnemonic = match (op, is_float, is_unsigned) {
            (BirBinOp::Add, true, _) => "fadd",
            (BirBinOp::Sub, true, _) => "fsub",
            (BirBinOp::Mul, true, _) => "fmul",
            (BirBinOp::Div, true, _) => "fdiv",
            (BirBinOp::Mod, true, _) => "frem",
            (BirBinOp::Add, false, _) => "add",
            (BirBinOp::Sub, false, _) => "sub",
            (BirBinOp::Mul, false, _) => "mul",
            (BirBinOp::Div, false, false) => "sdiv",
            (BirBinOp::Div, false, true) => "udiv",
            (BirBinOp::Mod, false, false) => "srem",
            (BirBinOp::Mod, false, true) => "urem",
            (BirBinOp::BitAnd | BirBinOp::And, _, _) => "and",
            (BirBinOp::BitOr | BirBinOp::Or, _, _) => "or",
            (BirBinOp::BitXor, _, _) => "xor",
            (BirBinOp::Shl, _, _) => "shl",
            (BirBinOp::Shr, _, false) => "ashr",
            (BirBinOp::Shr, _, true) => "lshr",
            _ => "add",
        };
        if matches!(mnemonic, "sdiv" | "udiv" | "srem" | "urem") {
            self.emit_int_div_guard(ty, &lhs.operand, &rhs.operand, is_unsigned);
        }
        let res = self.fresh_tmp();
        self.push_inst(format!(
            "{res} = {mnemonic} {ty} {}, {}",
            lhs.operand, rhs.operand
        ));
        LoweredVal {
            llvm_ty: ty.clone(),
            operand: res,
            bir_ty: result_ty.clone(),
        }
    }
}
