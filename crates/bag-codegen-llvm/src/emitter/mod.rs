//! Direct-to-`String` BIR → SSA LLVM 18+ IR emitter.

mod calls;
mod expr;
mod ops;
mod scan;
mod stmt;

use scan::scan_module_type_uses;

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

    /// Starts `label` as a block that calls `abort()` and never returns.
    fn emit_trap_block(&mut self, label: String) {
        self.start_bb(label);
        self.m.declare_abort();
        self.push_inst("call void @abort()");
        self.push_term("unreachable");
    }

    /// Bounds-checked address of `list[idx]` for a `%struct.BagList`.
    ///
    /// `list` is either a pointer to the list header (`list_is_ptr`) or the
    /// header by value. Loads `data_ptr` (field 0) and `len` (field 1) and
    /// traps unless `idx <u len`, which rejects negative indices too. The
    /// `getelementptr inbounds` is emitted only in the in-bounds block.
    fn emit_list_elem_ptr(
        &mut self,
        list: &str,
        list_is_ptr: bool,
        idx64: &str,
        elem_llvm: &str,
    ) -> String {
        if self.is_terminated() {
            return "undef".to_owned();
        }
        let data_ptr = self.fresh_tmp();
        let len = self.fresh_tmp();
        if list_is_ptr {
            let data_slot = self.fresh_tmp();
            let len_slot = self.fresh_tmp();
            self.push_inst(format!(
                "{data_slot} = getelementptr inbounds %struct.BagList, ptr {list}, i32 0, i32 0"
            ));
            self.push_inst(format!("{data_ptr} = load ptr, ptr {data_slot}, align 8"));
            self.push_inst(format!(
                "{len_slot} = getelementptr inbounds %struct.BagList, ptr {list}, i32 0, i32 1"
            ));
            self.push_inst(format!("{len} = load i64, ptr {len_slot}, align 8"));
        } else {
            self.push_inst(format!(
                "{data_ptr} = extractvalue %struct.BagList {list}, 0"
            ));
            self.push_inst(format!("{len} = extractvalue %struct.BagList {list}, 1"));
        }
        let in_bounds = self.fresh_tmp();
        self.push_inst(format!("{in_bounds} = icmp ult i64 {idx64}, {len}"));
        let ok_bb = self.fresh_bb("idx.ok");
        let oob_bb = self.fresh_bb("idx.oob");
        self.push_term(format!(
            "br i1 {in_bounds}, label %{ok_bb}, label %{oob_bb}"
        ));
        self.emit_trap_block(oob_bb);
        self.start_bb(ok_bb);
        let elem_ptr = self.fresh_tmp();
        self.push_inst(format!(
            "{elem_ptr} = getelementptr inbounds {elem_llvm}, ptr {data_ptr}, i64 {idx64}"
        ));
        elem_ptr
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
}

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
