//! Direct-to-`String` BIR → SSA LLVM 18+ IR emitter.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;

use bag_bir::{
    BirBinOp, BirCallee, BirConst, BirEnum, BirExpr, BirExprKind, BirFn, BirFormatPart, BirLit,
    BirMatchArm, BirModule, BirPattern, BirPlace, BirStmt, BirStmtKind, BirType, BirUnaryOp,
    BorrowMode, FnId, LocalId,
};
use bag_diag::{Diagnostic, DiagnosticBag};

use crate::types::{
    datalayout_for_triple, default_target_triple, enum_llvm_name, enum_variant_llvm_name,
    format_llvm_cstring, format_llvm_float, sanitize_ident, struct_llvm_name, TypeContext,
};
use crate::{LlvmCodegenOptions, LlvmCodegenOutput};

/// Emits complete, self-contained textual LLVM 18+ IR from a `BirModule`.
pub fn emit_module(module: &BirModule, opts: &LlvmCodegenOptions) -> LlvmCodegenOutput {
    let mut emitter = ModuleEmitter::new(module, opts);
    let ir = emitter.emit();
    LlvmCodegenOutput {
        ir,
        diagnostics: emitter.diagnostics,
    }
}

/// Resolved LLVM signature for a function or method in the module.
#[derive(Clone, Debug)]
struct FnSig {
    symbol: String,
    llvm_ret_ty: String,
    effective_ret_bir_ty: BirType,
    is_c_main: bool,
    params: Vec<ParamSig>,
}

#[derive(Clone, Debug)]
struct ParamSig {
    llvm_ty: String,
    borrow: BorrowMode,
    bir_ty: BirType,
}

/// Deduplicated global constant string pool (`@.str.0`, `@.str.1`, ...).
#[derive(Default)]
struct StringPool {
    by_content: HashMap<String, String>,
    entries: Vec<(String, String, usize)>,
}

impl StringPool {
    fn intern(&mut self, text: &str) -> String {
        if let Some(existing) = self.by_content.get(text) {
            return existing.clone();
        }
        let sym = format!("@.str.{}", self.entries.len());
        let (escaped, len) = format_llvm_cstring(text);
        self.by_content.insert(text.to_owned(), sym.clone());
        self.entries.push((sym.clone(), escaped, len));
        sym
    }
}

struct ModuleEmitter<'a> {
    module: &'a BirModule,
    opts: &'a LlvmCodegenOptions,
    types: TypeContext,
    diagnostics: DiagnosticBag,
    strings: StringPool,
    extern_decls: BTreeMap<String, String>,
    fn_sigs: HashMap<FnId, FnSig>,
    method_map: HashMap<(String, String), FnId>,
    const_symbols: HashMap<String, (String, BirType)>,
}

impl<'a> ModuleEmitter<'a> {
    fn new(module: &'a BirModule, opts: &'a LlvmCodegenOptions) -> Self {
        let mut types = TypeContext::from_module(module);
        scan_module_type_uses(module, &mut types);

        let mut emitter = Self {
            module,
            opts,
            types,
            diagnostics: DiagnosticBag::new(),
            strings: StringPool::default(),
            extern_decls: BTreeMap::new(),
            fn_sigs: HashMap::new(),
            method_map: HashMap::new(),
            const_symbols: HashMap::new(),
        };
        emitter.build_symbol_tables();
        emitter
    }

    fn build_symbol_tables(&mut self) {
        let mut method_owners: HashMap<FnId, String> = HashMap::new();

        for s in &self.module.structs {
            for &fn_id in &s.methods {
                method_owners.insert(fn_id, s.name.clone());
            }
        }
        for e in &self.module.enums {
            for &fn_id in &e.methods {
                method_owners.entry(fn_id).or_insert_with(|| e.name.clone());
            }
        }
        for imp in &self.module.impls {
            if let Some(target_name) = type_owner_name(&imp.target_ty) {
                for &fn_id in &imp.methods {
                    method_owners
                        .entry(fn_id)
                        .or_insert_with(|| target_name.clone());
                }
            }
        }

        let mut used_fn_symbols: HashSet<String> = HashSet::new();
        for func in &self.module.functions {
            let base_symbol = if let Some(owner) = method_owners.get(&func.id) {
                self.method_map
                    .insert((owner.clone(), func.name.clone()), func.id);
                format!("{}__{}", sanitize_ident(owner), sanitize_ident(&func.name))
            } else {
                sanitize_ident(&func.name)
            };

            let mut symbol = base_symbol.clone();
            let mut suffix = 1u32;
            while !used_fn_symbols.insert(symbol.clone()) {
                symbol = format!("{base_symbol}_{suffix}");
                suffix += 1;
            }

            let is_c_main = !method_owners.contains_key(&func.id)
                && func.name == "main"
                && func.params.is_empty()
                && func.ret_ty == BirType::Unit;

            let effective_ret_bir_ty = func.effective_ret_ty();
            let llvm_ret_ty = if is_c_main {
                "i32".to_owned()
            } else {
                self.types.llvm_ret_type(&effective_ret_bir_ty)
            };

            let params = func
                .params
                .iter()
                .map(|p| {
                    let llvm_ty = match p.borrow {
                        BorrowMode::Owned => self.types.llvm_value_type(&p.ty),
                        BorrowMode::SharedRef | BorrowMode::MutRef => "ptr".to_owned(),
                    };
                    ParamSig {
                        llvm_ty,
                        borrow: p.borrow,
                        bir_ty: p.ty.clone(),
                    }
                })
                .collect();

            self.fn_sigs.insert(
                func.id,
                FnSig {
                    symbol,
                    llvm_ret_ty,
                    effective_ret_bir_ty,
                    is_c_main,
                    params,
                },
            );
        }

        for c in &self.module.consts {
            let mut sym = sanitize_ident(&c.name);
            if used_fn_symbols.contains(&sym) {
                sym = format!("const_{sym}");
            }
            self.const_symbols
                .insert(c.name.clone(), (format!("@{sym}"), c.ty.clone()));
        }
    }

    fn declare_extern(&mut self, sym: &str, decl: &str) {
        self.extern_decls
            .entry(sym.to_owned())
            .or_insert_with(|| decl.to_owned());
    }

    fn declare_printf(&mut self) {
        self.declare_extern("printf", "declare i32 @printf(ptr, ...)");
    }

    fn declare_puts(&mut self) {
        self.declare_extern("puts", "declare i32 @puts(ptr)");
    }

    fn declare_snprintf(&mut self) {
        self.declare_extern("snprintf", "declare i32 @snprintf(ptr, i64, ptr, ...)");
    }

    fn declare_malloc(&mut self) {
        self.declare_extern("malloc", "declare ptr @malloc(i64)");
    }

    fn declare_abort(&mut self) {
        self.declare_extern("abort", "declare void @abort()");
    }

    fn declare_strlen(&mut self) {
        self.declare_extern("strlen", "declare i64 @strlen(ptr)");
    }

    fn declare_strcmp(&mut self) {
        self.declare_extern("strcmp", "declare i32 @strcmp(ptr, ptr)");
    }

    fn declare_pow_f64(&mut self) {
        self.declare_extern(
            "llvm.pow.f64",
            "declare double @llvm.pow.f64(double, double)",
        );
    }

    fn declare_pow_f32(&mut self) {
        self.declare_extern("llvm.pow.f32", "declare float @llvm.pow.f32(float, float)");
    }

    fn declare_sqrt_f64(&mut self) {
        self.declare_extern("llvm.sqrt.f64", "declare double @llvm.sqrt.f64(double)");
    }

    fn declare_sqrt_f32(&mut self) {
        self.declare_extern("llvm.sqrt.f32", "declare float @llvm.sqrt.f32(float)");
    }

    fn declare_fabs_f64(&mut self) {
        self.declare_extern("llvm.fabs.f64", "declare double @llvm.fabs.f64(double)");
    }

    fn declare_fabs_f32(&mut self) {
        self.declare_extern("llvm.fabs.f32", "declare float @llvm.fabs.f32(float)");
    }

    fn declare_floor_f64(&mut self) {
        self.declare_extern("llvm.floor.f64", "declare double @llvm.floor.f64(double)");
    }

    fn declare_floor_f32(&mut self) {
        self.declare_extern("llvm.floor.f32", "declare float @llvm.floor.f32(float)");
    }

    fn emit(&mut self) -> String {
        let mut fn_bodies = String::new();
        let mut emitted_fns: HashSet<FnId> = HashSet::new();

        for (code, span) in &self.module.inline_rust {
            self.diagnostics.emit(
                Diagnostic::warning("module-level `rust:` block skipped by direct LLVM backend")
                    .with_primary_label(*span, "Rust-only escape hatch")
                    .with_note(format!(
                        "skipped {} bytes of inline Rust; use the Rust backend for `rust:` blocks",
                        code.len()
                    )),
            );
        }

        for func in &self.module.functions {
            if !emitted_fns.insert(func.id) {
                continue;
            }
            if !func.generics.is_empty() {
                self.diagnostics.emit(
                    Diagnostic::note(format!(
                        "generic function `{}` lowered as erased `i64` template in direct LLVM IR",
                        func.name
                    ))
                    .with_primary_label(func.span, "generic function template"),
                );
            }
            let rendered = self.emit_function(func);
            fn_bodies.push_str(&rendered);
            fn_bodies.push('\n');
        }

        // Assemble final module text in canonical LLVM order:
        // 1. Header (ModuleID, datalayout, triple)
        // 2. Named struct / enum types
        // 3. Constants & string literal pool
        // 4. External declarations
        // 5. Function definitions
        // 6. Attribute groups
        let triple = self
            .opts
            .target_triple
            .as_deref()
            .unwrap_or(default_target_triple());
        let datalayout = datalayout_for_triple(triple);

        let mut out = String::with_capacity(fn_bodies.len() + 1024);
        let _ = writeln!(out, "; ModuleID = '{}'", self.module.name);
        let _ = writeln!(out, "source_filename = \"{}.bag\"", self.module.name);
        let _ = writeln!(out, "target datalayout = \"{datalayout}\"");
        let _ = writeln!(out, "target triple = \"{triple}\"");
        out.push('\n');

        self.types.emit_type_definitions(self.module, &mut out);

        if !self.module.consts.is_empty() {
            for c in &self.module.consts {
                self.emit_const(c, &mut out);
            }
            out.push('\n');
        }

        if !self.strings.entries.is_empty() {
            for (sym, escaped, len) in &self.strings.entries {
                let _ = writeln!(
                    out,
                    "{sym} = private unnamed_addr constant [{len} x i8] c\"{escaped}\", align 1"
                );
            }
            out.push('\n');
        }

        if !self.extern_decls.is_empty() {
            for decl in self.extern_decls.values() {
                out.push_str(decl);
                out.push('\n');
            }
            out.push('\n');
        }

        out.push_str(&fn_bodies);

        if !self.module.functions.is_empty() {
            if self.opts.opt_level == 0 {
                out.push_str("attributes #0 = { nounwind noinline optnone }\n");
            } else {
                out.push_str("attributes #0 = { nounwind }\n");
            }
        }

        out
    }

    fn emit_const(&self, c: &BirConst, out: &mut String) {
        let sym = self
            .const_symbols
            .get(&c.name)
            .map(|(s, _)| s.as_str())
            .unwrap_or("@const");
        let linkage = if c.is_pub { "" } else { "internal " };
        match &c.value.kind {
            BirExprKind::Lit(BirLit::Str(s)) => {
                let (escaped, len) = format_llvm_cstring(s);
                let _ = writeln!(
                    out,
                    "{sym} = {linkage}unnamed_addr constant [{len} x i8] c\"{escaped}\", align 1"
                );
            }
            BirExprKind::Lit(BirLit::Int(v)) => {
                let ty = self.types.llvm_value_type(&c.ty);
                let _ = writeln!(out, "{sym} = {linkage}constant {ty} {v}");
            }
            BirExprKind::Lit(BirLit::Uint(v)) => {
                let ty = self.types.llvm_value_type(&c.ty);
                let _ = writeln!(out, "{sym} = {linkage}constant {ty} {v}");
            }
            BirExprKind::Lit(BirLit::Bool(b)) => {
                let bval = if *b { "true" } else { "false" };
                let _ = writeln!(out, "{sym} = {linkage}constant i1 {bval}");
            }
            BirExprKind::Lit(BirLit::Float(f)) => {
                let ty = self.types.llvm_value_type(&c.ty);
                let fv = format_llvm_float(*f, matches!(c.ty, BirType::F32));
                let _ = writeln!(out, "{sym} = {linkage}constant {ty} {fv}");
            }
            BirExprKind::Lit(BirLit::Char(ch)) => {
                let _ = writeln!(out, "{sym} = {linkage}constant i32 {}", *ch as u32);
            }
            _ => {
                let ty = self.types.llvm_value_type(&c.ty);
                let _ = writeln!(out, "{sym} = {linkage}constant {ty} zeroinitializer");
            }
        }
    }

    fn emit_function(&mut self, func: &'a BirFn) -> String {
        let sig = self.fn_sigs[&func.id].clone();
        let mut fe = FnEmitter::new(self, func, sig);
        fe.emit()
    }
}

/// Runtime value lowered into LLVM IR.
#[derive(Clone, Debug)]
struct LoweredVal {
    llvm_ty: String,
    operand: String,
    bir_ty: BirType,
}

impl LoweredVal {
    fn unit() -> Self {
        Self {
            llvm_ty: "{}".to_owned(),
            operand: "zeroinitializer".to_owned(),
            bir_ty: BirType::Unit,
        }
    }
}

/// How a `LocalId` is backed inside a function.
#[derive(Clone, Debug)]
enum LocalStorage {
    /// Stack slot `alloca <val_llvm_ty>` in `entry:`.
    Alloca {
        ptr_reg: String,
        val_llvm_ty: String,
        bir_ty: BirType,
        align: usize,
    },
    /// Borrowed parameter (`SharedRef` / `MutRef`) passed directly as `ptr`.
    RefParam {
        ptr_reg: String,
        pointee_bir_ty: BirType,
    },
    /// Zero-sized unit local (no stack allocation needed).
    Unit,
}

#[derive(Clone, Debug)]
struct BasicBlock {
    label: String,
    insts: Vec<String>,
    terminated: bool,
}

impl BasicBlock {
    fn new(label: String) -> Self {
        Self {
            label,
            insts: Vec::new(),
            terminated: false,
        }
    }
}

#[derive(Clone, Debug)]
struct LoopTargets {
    break_bb: String,
    continue_bb: String,
}

#[derive(Clone, Debug)]
struct TryTarget {
    result_slot: String,
    result_llvm_ty: String,
    ok_bir_ty: BirType,
    err_bir_ty: BirType,
    exit_bb: String,
}

struct FnEmitter<'m, 'a> {
    m: &'m mut ModuleEmitter<'a>,
    func: &'a BirFn,
    sig: FnSig,
    entry_allocas: Vec<String>,
    entry_param_stores: Vec<String>,
    blocks: Vec<BasicBlock>,
    cur_bb: usize,
    next_tmp: u32,
    next_bb: u32,
    used_regs: HashSet<String>,
    locals: HashMap<LocalId, LocalStorage>,
    param_regs: Vec<String>,
    loop_stack: Vec<LoopTargets>,
    try_stack: Vec<TryTarget>,
}

impl<'m, 'a> FnEmitter<'m, 'a> {
    fn new(m: &'m mut ModuleEmitter<'a>, func: &'a BirFn, sig: FnSig) -> Self {
        Self {
            m,
            func,
            sig,
            entry_allocas: Vec::new(),
            entry_param_stores: Vec::new(),
            blocks: vec![BasicBlock::new("entry".to_owned())],
            cur_bb: 0,
            next_tmp: 0,
            next_bb: 0,
            used_regs: HashSet::new(),
            locals: HashMap::new(),
            param_regs: Vec::new(),
            loop_stack: Vec::new(),
            try_stack: Vec::new(),
        }
    }

    fn fresh_tmp(&mut self) -> String {
        loop {
            let name = format!("%t{}", self.next_tmp);
            self.next_tmp += 1;
            if self.used_regs.insert(name.clone()) {
                return name;
            }
        }
    }

    fn fresh_named_reg(&mut self, base: &str) -> String {
        let clean = sanitize_ident(base);
        let first = format!("%{clean}");
        if self.used_regs.insert(first.clone()) {
            return first;
        }
        let mut idx = 1u32;
        loop {
            let candidate = format!("%{clean}.{idx}");
            idx += 1;
            if self.used_regs.insert(candidate.clone()) {
                return candidate;
            }
        }
    }

    fn fresh_bb(&mut self, prefix: &str) -> String {
        let id = self.next_bb;
        self.next_bb += 1;
        format!("{prefix}.{id}")
    }

    fn start_bb(&mut self, label: String) {
        self.blocks.push(BasicBlock::new(label));
        self.cur_bb = self.blocks.len() - 1;
    }

    fn cur_label(&self) -> String {
        self.blocks[self.cur_bb].label.clone()
    }

    fn is_terminated(&self) -> bool {
        self.blocks[self.cur_bb].terminated
    }

    fn push_inst(&mut self, inst: impl Into<String>) {
        if !self.blocks[self.cur_bb].terminated {
            self.blocks[self.cur_bb].insts.push(inst.into());
        }
    }

    fn push_term(&mut self, inst: impl Into<String>) {
        if !self.blocks[self.cur_bb].terminated {
            self.blocks[self.cur_bb].insts.push(inst.into());
            self.blocks[self.cur_bb].terminated = true;
        }
    }

    fn push_comment(&mut self, comment: impl AsRef<str>) {
        if self.m.opts.emit_comments && !self.blocks[self.cur_bb].terminated {
            for line in comment.as_ref().lines() {
                self.blocks[self.cur_bb].insts.push(format!("; {line}"));
            }
        }
    }

    fn alloc_temp_slot(&mut self, llvm_ty: &str, align: usize, hint: &str) -> String {
        let reg = self.fresh_named_reg(hint);
        let align = align.max(1);
        self.entry_allocas
            .push(format!("{reg} = alloca {llvm_ty}, align {align}"));
        reg
    }

    fn emit(&mut self) -> String {
        // 1. Register parameters and allocate stack slots for owned params + locals in `entry:`.
        let mut param_local_ids: HashSet<LocalId> = HashSet::new();
        for p in &self.func.params {
            param_local_ids.insert(p.local);
            let reg = self.fresh_named_reg(&p.name);
            self.param_regs.push(reg.clone());

            match p.borrow {
                BorrowMode::Owned => {
                    if matches!(p.ty, BirType::Unit | BirType::Never) {
                        self.locals.insert(p.local, LocalStorage::Unit);
                    } else {
                        let llvm_ty = self.m.types.llvm_value_type(&p.ty);
                        let align = self.m.types.type_align(self.m.module, &p.ty).max(1);
                        let slot = self.fresh_named_reg(&format!("{}.addr", p.name));
                        self.entry_allocas
                            .push(format!("{slot} = alloca {llvm_ty}, align {align}"));
                        self.entry_param_stores
                            .push(format!("store {llvm_ty} {reg}, ptr {slot}, align {align}"));
                        self.locals.insert(
                            p.local,
                            LocalStorage::Alloca {
                                ptr_reg: slot,
                                val_llvm_ty: llvm_ty,
                                bir_ty: p.ty.clone(),
                                align,
                            },
                        );
                    }
                }
                BorrowMode::SharedRef | BorrowMode::MutRef => {
                    self.locals.insert(
                        p.local,
                        LocalStorage::RefParam {
                            ptr_reg: reg,
                            pointee_bir_ty: p.ty.clone(),
                        },
                    );
                }
            }
        }

        for local in &self.func.locals {
            if param_local_ids.contains(&local.id) {
                continue;
            }
            if matches!(local.ty, BirType::Unit | BirType::Never) {
                self.locals.insert(local.id, LocalStorage::Unit);
            } else {
                let llvm_ty = self.m.types.llvm_value_type(&local.ty);
                let align = self.m.types.type_align(self.m.module, &local.ty).max(1);
                let slot = self.fresh_named_reg(&format!("{}.addr", local.name));
                self.entry_allocas
                    .push(format!("{slot} = alloca {llvm_ty}, align {align}"));
                self.locals.insert(
                    local.id,
                    LocalStorage::Alloca {
                        ptr_reg: slot,
                        val_llvm_ty: llvm_ty,
                        bir_ty: local.ty.clone(),
                        align,
                    },
                );
            }
        }

        // 2. Lower function body statements.
        for stmt in &self.func.body {
            if self.is_terminated() {
                break;
            }
            self.lower_stmt(stmt);
        }

        // 3. Ensure final basic block has a valid terminator.
        if !self.is_terminated() {
            if self.sig.is_c_main {
                self.push_term("ret i32 0");
            } else if self.func.err_ty.is_some() && self.func.ret_ty == BirType::Unit {
                let res_ty = self.sig.llvm_ret_ty.clone();
                let r0 = self.fresh_tmp();
                self.push_inst(format!(
                    "{r0} = insertvalue {res_ty} zeroinitializer, i1 true, 0"
                ));
                self.push_term(format!("ret {res_ty} {r0}"));
            } else if self.sig.llvm_ret_ty == "void" {
                self.push_term("ret void");
            } else {
                let ret_ty = self.sig.llvm_ret_ty.clone();
                self.push_term(format!("ret {ret_ty} zeroinitializer"));
            }
        }

        // 4. Format function header + blocks.
        let mut out = String::new();
        if self.m.opts.emit_comments {
            let _ = writeln!(out, "; bir fn {} (id={})", self.func.name, self.func.id);
        }

        let mut param_list = Vec::with_capacity(self.func.params.len());
        for (idx, p) in self.func.params.iter().enumerate() {
            let p_sig = &self.sig.params[idx];
            let reg = &self.param_regs[idx];
            let attrs = match p.borrow {
                BorrowMode::Owned => "",
                BorrowMode::SharedRef => " readonly nonnull",
                BorrowMode::MutRef => " nonnull",
            };
            param_list.push(format!("{}{attrs} {reg}", p_sig.llvm_ty));
        }

        let _ = writeln!(
            out,
            "define {} @{}({}) #0 {{",
            self.sig.llvm_ret_ty,
            self.sig.symbol,
            param_list.join(", ")
        );

        for (bb_idx, bb) in self.blocks.iter().enumerate() {
            let _ = writeln!(out, "{}:", bb.label);
            if bb_idx == 0 {
                for alloca in &self.entry_allocas {
                    let _ = writeln!(out, "  {alloca}");
                }
                for store in &self.entry_param_stores {
                    let _ = writeln!(out, "  {store}");
                }
            }
            for inst in &bb.insts {
                let _ = writeln!(out, "  {inst}");
            }
        }

        out.push_str("}\n");
        out
    }

    // =========================================================================
    // Statements
    // =========================================================================

    fn lower_stmt(&mut self, stmt: &BirStmt) {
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

    fn lower_return(&mut self, opt_expr: Option<&BirExpr>) {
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

    fn lower_raise(&mut self, err_expr: &BirExpr) {
        let err_val = self.lower_expr(err_expr);
        self.emit_error_exit(err_val);
    }

    fn emit_error_exit(&mut self, err_val: LoweredVal) {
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

    fn lower_if_stmt(&mut self, cond: &BirExpr, then_body: &[BirStmt], else_body: &[BirStmt]) {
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

    fn lower_while_stmt(&mut self, cond: &BirExpr, body: &[BirStmt]) {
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

    fn lower_for_stmt(
        &mut self,
        binding: LocalId,
        iter: &BirExpr,
        _by_ref: BorrowMode,
        body: &[BirStmt],
    ) {
        // Case 1: Range expression or `range(...)` builtin
        if let Some((start_expr, end_expr, step_expr, inclusive)) = extract_range_parts(iter) {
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

    fn lower_match_stmt(&mut self, scrutinee: &BirExpr, arms: &[BirMatchArm]) {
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

    fn ensure_scrutinee_ptr(&mut self, scrut: &LoweredVal, base_ty: &BirType) -> String {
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

    fn lower_enum_switch_match(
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

    fn lower_option_match(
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

    fn lower_result_match(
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

    fn lower_int_switch_match(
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

    fn lower_cascading_match(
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

    fn test_pattern(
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

    fn bind_pattern(&mut self, pat: &BirPattern, val: LoweredVal) {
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

    // =========================================================================
    // Places & Local Storage
    // =========================================================================

    fn store_local(&mut self, id: LocalId, val: LoweredVal) {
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

    fn lower_place_ptr(&mut self, place: &BirPlace) -> Option<(String, BirType)> {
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
                    let data_ptr_slot = self.fresh_tmp();
                    let data_ptr = self.fresh_tmp();
                    self.push_inst(format!(
                        "{data_ptr_slot} = getelementptr inbounds %struct.BagList, ptr {deref_ptr}, i32 0, i32 0"
                    ));
                    self.push_inst(format!(
                        "{data_ptr} = load ptr, ptr {data_ptr_slot}, align 8"
                    ));
                    let idx_val = self.lower_expr(index);
                    let idx64 = self.coerce_val(idx_val, "i64", &BirType::I64);
                    let elem_llvm = self.m.types.llvm_value_type(&elem_ty);
                    let elem_ptr = self.fresh_tmp();
                    self.push_inst(format!(
                        "{elem_ptr} = getelementptr inbounds {elem_llvm}, ptr {data_ptr}, i64 {}",
                        idx64.operand
                    ));
                    Some((elem_ptr, elem_ty))
                } else {
                    None
                }
            }
        }
    }

    fn peel_pointer_chain(&mut self, mut ptr: String, mut ty: BirType) -> (String, BirType) {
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

    fn resolve_field(&self, base_ty: &BirType, field: &str) -> Option<(usize, BirType, String)> {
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

    // =========================================================================
    // Expressions
    // =========================================================================

    fn lower_cond(&mut self, expr: &BirExpr) -> LoweredVal {
        let v = self.lower_expr(expr);
        self.coerce_val(v, "i1", &BirType::Bool)
    }

    fn lower_expr(&mut self, expr: &BirExpr) -> LoweredVal {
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

    fn lower_lit(&mut self, lit: &BirLit, ty: &BirType) -> LoweredVal {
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

    fn lower_local_read(&mut self, id: LocalId, expected_ty: &BirType) -> LoweredVal {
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

    fn lower_borrow_expr(&mut self, inner: &BirExpr, outer_ty: &BirType) -> LoweredVal {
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

    fn try_lower_addr(&mut self, expr: &BirExpr) -> Option<String> {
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

    fn lower_wrap_ptr(&mut self, inner: &BirExpr, outer_ty: &BirType) -> LoweredVal {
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

    fn lower_unwrap_ptr(&mut self, inner: &BirExpr, result_ty: &BirType) -> LoweredVal {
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

    fn lower_unary(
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

    fn lower_binary(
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

    fn lower_short_circuit(&mut self, op: BirBinOp, lhs: &BirExpr, rhs: &BirExpr) -> LoweredVal {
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

    fn emit_binary_op(
        &mut self,
        op: BirBinOp,
        lhs: LoweredVal,
        rhs: LoweredVal,
        result_ty: &BirType,
    ) -> LoweredVal {
        let ty = &lhs.llvm_ty;
        let is_float = TypeContext::is_float(&lhs.bir_ty);
        let is_unsigned = TypeContext::is_unsigned_int(&lhs.bir_ty) || lhs.bir_ty == BirType::Bool;

        // String comparisons via `@strcmp`.
        if lhs.bir_ty == BirType::Str
            && matches!(
                op,
                BirBinOp::Eq
                    | BirBinOp::Ne
                    | BirBinOp::Lt
                    | BirBinOp::Le
                    | BirBinOp::Gt
                    | BirBinOp::Ge
            )
        {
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
                BirBinOp::Ge => "sge",
                _ => unreachable!(),
            };
            let res = self.fresh_tmp();
            self.push_inst(format!("{res} = icmp {pred} i32 {cmp_i32}, 0"));
            return LoweredVal {
                llvm_ty: "i1".to_owned(),
                operand: res,
                bir_ty: BirType::Bool,
            };
        }

        // Power (`**`) via LLVM math intrinsics.
        if op == BirBinOp::Pow {
            if is_float {
                let res = self.fresh_tmp();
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
                return LoweredVal {
                    llvm_ty: ty.clone(),
                    operand: res,
                    bir_ty: result_ty.clone(),
                };
            } else {
                // Convert integer operands to double -> llvm.pow.f64 -> back to int.
                self.m.declare_pow_f64();
                let lf = self.fresh_tmp();
                let rf = self.fresh_tmp();
                let pow_f = self.fresh_tmp();
                let res = self.fresh_tmp();
                let to_fp = if is_unsigned { "uitofp" } else { "sitofp" };
                let from_fp = if is_unsigned { "fptoui" } else { "fptosi" };
                self.push_inst(format!("{lf} = {to_fp} {ty} {} to double", lhs.operand));
                self.push_inst(format!("{rf} = {to_fp} {ty} {} to double", rhs.operand));
                self.push_inst(format!(
                    "{pow_f} = call double @llvm.pow.f64(double {lf}, double {rf})"
                ));
                self.push_inst(format!("{res} = {from_fp} double {pow_f} to {ty}"));
                return LoweredVal {
                    llvm_ty: ty.clone(),
                    operand: res,
                    bir_ty: result_ty.clone(),
                };
            }
        }

        // Floor division (`//`).
        if op == BirBinOp::FloorDiv {
            if is_float {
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
                return LoweredVal {
                    llvm_ty: ty.clone(),
                    operand: res,
                    bir_ty: result_ty.clone(),
                };
            } else if is_unsigned {
                let res = self.fresh_tmp();
                self.push_inst(format!(
                    "{res} = udiv {ty} {}, {}",
                    lhs.operand, rhs.operand
                ));
                return LoweredVal {
                    llvm_ty: ty.clone(),
                    operand: res,
                    bir_ty: result_ty.clone(),
                };
            } else {
                // Exact Python-style floor division for signed integers:
                // q = a / b; r = a % b; if r != 0 && (a ^ b) < 0 { q - 1 } else { q }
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
                return LoweredVal {
                    llvm_ty: ty.clone(),
                    operand: res,
                    bir_ty: result_ty.clone(),
                };
            }
        }

        // Comparisons.
        if matches!(
            op,
            BirBinOp::Eq | BirBinOp::Ne | BirBinOp::Lt | BirBinOp::Le | BirBinOp::Gt | BirBinOp::Ge
        ) {
            let res = self.fresh_tmp();
            if is_float {
                let pred = match op {
                    BirBinOp::Eq => "oeq",
                    BirBinOp::Ne => "one",
                    BirBinOp::Lt => "olt",
                    BirBinOp::Le => "ole",
                    BirBinOp::Gt => "ogt",
                    BirBinOp::Ge => "oge",
                    _ => unreachable!(),
                };
                self.push_inst(format!(
                    "{res} = fcmp {pred} {ty} {}, {}",
                    lhs.operand, rhs.operand
                ));
            } else {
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
                    (BirBinOp::Ge, true) => "uge",
                    _ => unreachable!(),
                };
                self.push_inst(format!(
                    "{res} = icmp {pred} {ty} {}, {}",
                    lhs.operand, rhs.operand
                ));
            }
            return LoweredVal {
                llvm_ty: "i1".to_owned(),
                operand: res,
                bir_ty: BirType::Bool,
            };
        }

        // Standard arithmetic & bitwise ops.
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
            (BirBinOp::BitAnd, _, _) | (BirBinOp::And, _, _) => "and",
            (BirBinOp::BitOr, _, _) | (BirBinOp::Or, _, _) => "or",
            (BirBinOp::BitXor, _, _) => "xor",
            (BirBinOp::Shl, _, _) => "shl",
            (BirBinOp::Shr, _, false) => "ashr",
            (BirBinOp::Shr, _, true) => "lshr",
            _ => "add",
        };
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

    // =========================================================================
    // Calls & Builtins
    // =========================================================================

    fn lower_call(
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

    fn emit_direct_fn_call(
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

    fn lower_arg_for_param(&mut self, arg_expr: &BirExpr, p_sig: &ParamSig) -> LoweredVal {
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

    fn lower_method_call(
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

    fn lower_builtin_call(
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

    fn lower_print_builtin(&mut self, args: &[BirExpr]) {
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

    fn promote_for_printf(&mut self, val: LoweredVal) -> (&'static str, (String, String)) {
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

    fn emit_strlen_i32(&mut self, s: LoweredVal, result_ty: &BirType) -> LoweredVal {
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

    fn emit_list_len(&mut self, list_val: LoweredVal, result_ty: &BirType) -> LoweredVal {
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

    fn emit_dict_len(&mut self, dict_val: LoweredVal, result_ty: &BirType) -> LoweredVal {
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

    fn emit_external_call(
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

    // =========================================================================
    // Aggregates, Enums, Option, Result, Format
    // =========================================================================

    fn lower_struct_init(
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

    fn lower_enum_init(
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

    fn lower_field_access(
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

    fn lower_index_access(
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
                let data_ptr = if base_val.llvm_ty == "ptr" {
                    let dp_slot = self.fresh_tmp();
                    let dp = self.fresh_tmp();
                    self.push_inst(format!(
                        "{dp_slot} = getelementptr inbounds %struct.BagList, ptr {}, i32 0, i32 0",
                        base_val.operand
                    ));
                    self.push_inst(format!("{dp} = load ptr, ptr {dp_slot}, align 8"));
                    dp
                } else {
                    let dp = self.fresh_tmp();
                    self.push_inst(format!(
                        "{dp} = extractvalue %struct.BagList {}, 0",
                        base_val.operand
                    ));
                    dp
                };
                let idx_val = self.lower_expr(index);
                let idx64 = self.coerce_val(idx_val, "i64", &BirType::I64);
                let elem_llvm = self.m.types.llvm_value_type(&elem_ty);
                let align = self.m.types.type_align(self.m.module, &elem_ty).max(1);
                let gep = self.fresh_tmp();
                let loaded = self.fresh_tmp();
                self.push_inst(format!(
                    "{gep} = getelementptr inbounds {elem_llvm}, ptr {data_ptr}, i64 {}",
                    idx64.operand
                ));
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

    fn lower_tuple(&mut self, elems: &[BirExpr], result_ty: &BirType) -> LoweredVal {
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

    fn lower_list(&mut self, elems: &[BirExpr], result_ty: &BirType) -> LoweredVal {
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

    fn lower_dict(&mut self, entries: &[(BirExpr, BirExpr)], result_ty: &BirType) -> LoweredVal {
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

    fn lower_format(&mut self, parts: &[BirFormatPart]) -> LoweredVal {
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
                    let (spec, promoted) = self.promote_for_printf(v);
                    fmt.push_str(spec);
                    fmt_args.push(promoted);
                }
            }
        }

        self.m.declare_malloc();
        self.m.declare_snprintf();
        let buf = self.fresh_tmp();
        self.push_inst(format!("{buf} = call ptr @malloc(i64 256)"));
        let fmt_sym = self.m.strings.intern(&fmt);
        let mut call_args = vec![
            format!("ptr {buf}"),
            "i64 256".to_owned(),
            format!("ptr {fmt_sym}"),
        ];
        for (ty, op) in fmt_args {
            call_args.push(format!("{ty} {op}"));
        }
        let n_reg = self.fresh_tmp();
        self.push_inst(format!(
            "{n_reg} = call i32 (ptr, i64, ptr, ...) @snprintf({})",
            call_args.join(", ")
        ));
        LoweredVal {
            llvm_ty: "ptr".to_owned(),
            operand: buf,
            bir_ty: BirType::Str,
        }
    }

    fn lower_some(&mut self, inner: &BirExpr, result_ty: &BirType) -> LoweredVal {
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

    fn lower_result_ctor(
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

    fn lower_try_propagate(&mut self, inner: &BirExpr, result_ty: &BirType) -> LoweredVal {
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

    fn lower_if_expr(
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

    fn lower_block_expr(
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

    // =========================================================================
    // Type Coercion Helper
    // =========================================================================

    fn coerce_val(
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

// =============================================================================
// Helper utilities
// =============================================================================

fn peel_ref(ty: &BirType) -> &BirType {
    match ty {
        BirType::Ref { inner, .. } => peel_ref(inner),
        other => other,
    }
}

fn peel_ref_and_smart_ptr(ty: &BirType) -> &BirType {
    match ty {
        BirType::Ref { inner, .. } | BirType::SmartPtr { inner, .. } => {
            peel_ref_and_smart_ptr(inner)
        }
        other => other,
    }
}

fn type_owner_name(ty: &BirType) -> Option<String> {
    match peel_ref_and_smart_ptr(ty) {
        BirType::Struct { name, .. } | BirType::Enum { name, .. } => Some(name.clone()),
        _ => None,
    }
}

#[allow(clippy::type_complexity)]
fn extract_range_parts(
    iter: &BirExpr,
) -> Option<(Option<&BirExpr>, Option<&BirExpr>, Option<&BirExpr>, bool)> {
    match &iter.kind {
        BirExprKind::Range {
            start,
            end,
            inclusive,
        } => Some((start.as_deref(), end.as_deref(), None, *inclusive)),
        BirExprKind::Call {
            callee: BirCallee::Builtin(name),
            args,
            ..
        } if name == "range" => match args.len() {
            1 => Some((None, Some(&args[0]), None, false)),
            2 => Some((Some(&args[0]), Some(&args[1]), None, false)),
            3 => Some((Some(&args[0]), Some(&args[1]), Some(&args[2]), false)),
            _ => None,
        },
        _ => None,
    }
}

fn scan_module_type_uses(module: &BirModule, types: &mut TypeContext) {
    for c in &module.consts {
        types.record_type_uses(&c.ty);
        scan_expr_types(&c.value, types);
    }
    for s in &module.structs {
        for f in &s.fields {
            types.record_type_uses(&f.ty);
        }
    }
    for e in &module.enums {
        for v in &e.variants {
            for f in &v.fields {
                types.record_type_uses(&f.ty);
            }
        }
    }
    for func in &module.functions {
        types.record_type_uses(&func.ret_ty);
        if let Some(err) = &func.err_ty {
            types.record_type_uses(err);
        }
        for p in &func.params {
            types.record_type_uses(&p.ty);
        }
        for l in &func.locals {
            types.record_type_uses(&l.ty);
        }
        for stmt in &func.body {
            scan_stmt_types(stmt, types);
        }
    }
}

fn scan_stmt_types(stmt: &BirStmt, types: &mut TypeContext) {
    match &stmt.kind {
        BirStmtKind::Let { value, .. }
        | BirStmtKind::Assign { value, .. }
        | BirStmtKind::AugAssign { value, .. }
        | BirStmtKind::Expr(value)
        | BirStmtKind::Raise(value) => scan_expr_types(value, types),
        BirStmtKind::Return(Some(v)) => scan_expr_types(v, types),
        BirStmtKind::Return(None)
        | BirStmtKind::Break
        | BirStmtKind::Continue
        | BirStmtKind::InlineRust { .. } => {}
        BirStmtKind::If {
            cond,
            then_body,
            else_body,
        } => {
            scan_expr_types(cond, types);
            for s in then_body {
                scan_stmt_types(s, types);
            }
            for s in else_body {
                scan_stmt_types(s, types);
            }
        }
        BirStmtKind::While { cond, body } => {
            scan_expr_types(cond, types);
            for s in body {
                scan_stmt_types(s, types);
            }
        }
        BirStmtKind::For { iter, body, .. } => {
            scan_expr_types(iter, types);
            for s in body {
                scan_stmt_types(s, types);
            }
        }
        BirStmtKind::Match { scrutinee, arms } => {
            scan_expr_types(scrutinee, types);
            for arm in arms {
                if let Some(g) = &arm.guard {
                    scan_expr_types(g, types);
                }
                for s in &arm.body {
                    scan_stmt_types(s, types);
                }
            }
        }
        BirStmtKind::WithScope { resource, body, .. } => {
            scan_expr_types(resource, types);
            for s in body {
                scan_stmt_types(s, types);
            }
        }
        BirStmtKind::Spawn { body, .. } | BirStmtKind::UnsafeBlock { body } => {
            for s in body {
                scan_stmt_types(s, types);
            }
        }
    }
}

fn scan_expr_types(expr: &BirExpr, types: &mut TypeContext) {
    types.record_type_uses(&expr.ty);
    match &expr.kind {
        BirExprKind::List(_) => types.needs_list_type = true,
        BirExprKind::Dict(_) => types.needs_dict_type = true,
        _ => {}
    }
    match &expr.kind {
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
        | BirExprKind::Raise(e) => scan_expr_types(e, types),
        BirExprKind::Binary { lhs, rhs, .. }
        | BirExprKind::Index {
            base: lhs,
            index: rhs,
        } => {
            scan_expr_types(lhs, types);
            scan_expr_types(rhs, types);
        }
        BirExprKind::Call { callee, args, .. } => {
            match callee {
                BirCallee::Method { receiver, .. } | BirCallee::Value(receiver) => {
                    scan_expr_types(receiver, types);
                }
                _ => {}
            }
            for a in args {
                scan_expr_types(a, types);
            }
        }
        BirExprKind::StructInit { fields, .. } => {
            for (_, e) in fields {
                scan_expr_types(e, types);
            }
        }
        BirExprKind::EnumInit { fields, .. } => {
            for (_, e) in fields {
                scan_expr_types(e, types);
            }
        }
        BirExprKind::Tuple(es) | BirExprKind::List(es) => {
            for e in es {
                scan_expr_types(e, types);
            }
        }
        BirExprKind::Dict(entries) => {
            for (k, v) in entries {
                scan_expr_types(k, types);
                scan_expr_types(v, types);
            }
        }
        BirExprKind::Format { parts } => {
            for p in parts {
                if let BirFormatPart::Expr { expr: e, .. } = p {
                    scan_expr_types(e, types);
                }
            }
        }
        BirExprKind::Range { start, end, .. } => {
            if let Some(s) = start {
                scan_expr_types(s, types);
            }
            if let Some(e) = end {
                scan_expr_types(e, types);
            }
        }
        BirExprKind::IfExpr {
            cond,
            then_expr,
            else_expr,
        } => {
            scan_expr_types(cond, types);
            scan_expr_types(then_expr, types);
            scan_expr_types(else_expr, types);
        }
        BirExprKind::Block { stmts, tail } | BirExprKind::UnsafeBlock { body: stmts, tail } => {
            for s in stmts {
                scan_stmt_types(s, types);
            }
            if let Some(t) = tail {
                scan_expr_types(t, types);
            }
        }
        BirExprKind::Spawn { body, .. } => {
            for s in body {
                scan_stmt_types(s, types);
            }
        }
        BirExprKind::Closure { body, .. } => scan_expr_types(body, types),
        BirExprKind::Lit(_)
        | BirExprKind::Local(_)
        | BirExprKind::ExternalPath(_)
        | BirExprKind::InlineRust { .. } => {}
    }
}
