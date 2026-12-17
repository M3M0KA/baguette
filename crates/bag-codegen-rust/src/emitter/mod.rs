use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use bag_bir::{
    BirBinOp, BirCallee, BirConst, BirEnum, BirExpr, BirExprKind, BirField, BirFn, BirFormatPart,
    BirImpl, BirImport, BirLit, BirModule, BirParam, BirPattern, BirPlace, BirProtocol, BirStmt,
    BirStmtKind, BirStruct, BirType, BirUnaryOp, BirVariant, BorrowMode, FnId, GenericParam,
    LocalId, SmartPtrKind, TraitBound,
};
use bag_diag::DiagnosticBag;
use bag_span::Span;
use bag_std_registry::StdRegistry;

use crate::{AsyncRuntime, CodegenConfig, CodegenOutput, GeneratedSpan};

mod call;
mod expr;
mod func;
mod helpers;
mod items;
mod json;
mod pattern;
mod stmt;
mod types;

use helpers::*;
use json::{is_bir_enum_json_compatible, is_bir_struct_json_compatible};

/// Pre-sized buffer + source-map tracker for direct BIR-to-Rust emission.
struct Emitter<'a> {
    module: &'a BirModule,
    config: &'a CodegenConfig,
    buf: String,
    span_map: Vec<GeneratedSpan>,
    line: u32,
    col: u32,
    indent: usize,
}

/// Per-function context for local variable naming, return wrapping, and type lookups.
struct FnCtx<'a> {
    func: &'a BirFn,
    local_names: HashMap<LocalId, String>,
    has_err: bool,
    in_async_try: bool,
}

impl<'a> FnCtx<'a> {
    fn new(func: &'a BirFn) -> Self {
        let mut counts: HashMap<&str, usize> = HashMap::new();
        for local in &func.locals {
            *counts.entry(local.name.as_str()).or_insert(0) += 1;
        }
        let self_local = func.params.iter().find(|p| p.is_self).map(|p| p.local);

        let mut local_names = HashMap::with_capacity(func.locals.len());
        for local in &func.locals {
            let resolved = if Some(local.id) == self_local {
                "self".to_owned()
            } else if local.name.is_empty() {
                format!("__tmp_{}", local.id.0)
            } else if counts.get(local.name.as_str()).copied().unwrap_or(0) > 1 {
                format!("{}_{}", sanitize_ident(&local.name), local.id.0)
            } else {
                sanitize_ident(&local.name)
            };
            local_names.insert(local.id, resolved);
        }

        Self {
            func,
            local_names,
            has_err: func.err_ty.is_some(),
            in_async_try: false,
        }
    }

    fn local_name(&self, id: LocalId) -> String {
        self.local_names
            .get(&id)
            .cloned()
            .unwrap_or_else(|| format!("__tmp_{}", id.0))
    }

    fn local_ty(&self, id: LocalId) -> Option<&'a BirType> {
        self.func.local(id).map(|l| &l.ty)
    }

    fn local_is_mut(&self, id: LocalId) -> bool {
        self.func.local(id).is_some_and(|l| l.is_mut)
    }

    fn local_ptr(&self, id: LocalId) -> SmartPtrKind {
        self.func
            .local(id)
            .map(|l| l.ptr)
            .unwrap_or(SmartPtrKind::None)
    }

    fn param_borrow(&self, id: LocalId) -> Option<BorrowMode> {
        self.func
            .params
            .iter()
            .find(|p| p.local == id)
            .map(|p| p.borrow)
    }
}

pub(crate) fn emit_module(
    module: &BirModule,
    config: &CodegenConfig,
    _diags: &mut DiagnosticBag,
) -> CodegenOutput {
    let est_cap = bag_std::EMBEDDED_PRELUDE.len()
        + module.functions.len() * 512
        + module.structs.len() * 256
        + module.enums.len() * 256
        + 512;

    let mut e = Emitter {
        module,
        config,
        buf: String::with_capacity(est_cap),
        span_map: Vec::with_capacity(module.functions.len() * 16),
        line: 1,
        col: 1,
        indent: 0,
    };

    e.emit_all();

    CodegenOutput {
        rust_source: e.buf,
        span_map: e.span_map,
    }
}

impl<'a> Emitter<'a> {
    #[inline]
    fn write(&mut self, s: &str) {
        self.buf.push_str(s);
        for b in s.bytes() {
            if b == b'\n' {
                self.line += 1;
                self.col = 1;
            } else {
                self.col += 1;
            }
        }
    }

    #[inline]
    fn writeln(&mut self, s: &str) {
        self.write(s);
        self.write("\n");
    }

    #[inline]
    fn write_indent(&mut self) {
        for _ in 0..self.indent {
            self.write("    ");
        }
    }

    #[inline]
    fn record_span(&mut self, span: Span) {
        if !span.is_dummy() {
            self.span_map.push(GeneratedSpan {
                rs_line: self.line,
                rs_col: self.col,
                bag_span: span,
            });
        }
    }

    fn maybe_line_directive(&mut self, span: Span) {
        if self.config.emit_line_directives && !span.is_dummy() {
            self.write_indent();
            let directive = format!("// @bag:{}:{}:{}\n", span.file.0, span.start, span.end);
            self.write(&directive);
        }
    }

    /// Emits a poison-recovering `Mutex` guard acquisition: a panic in another thread must not
    /// cascade into every later user of the lock.
    fn write_lock(&mut self) {
        self.write(".lock().unwrap_or_else(|e| e.into_inner())");
    }

    fn write_lock_clone(&mut self) {
        self.write_lock();
        self.write(".clone()");
    }

    /// Emits a poison-recovering exclusive `RwLock` guard acquisition.
    fn write_write_lock(&mut self) {
        self.write(".write().unwrap_or_else(|e| e.into_inner())");
    }

    /// Emits a poison-recovering shared `RwLock` guard acquisition.
    fn write_read_lock(&mut self) {
        self.write(".read().unwrap_or_else(|e| e.into_inner())");
    }

    fn write_read_lock_clone(&mut self) {
        self.write_read_lock();
        self.write(".clone()");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bag_bir::builder::ModuleBuilder;
    use bag_span::FileId;

    fn emit_unwrap(kind: SmartPtrKind, mutable: bool, ty: BirType) -> String {
        let mb = ModuleBuilder::new("locks", FileId(0));
        let mut fb = mb.start_fn("f", BirType::Unit);
        let id = fb.add_param("shared", ty.clone(), BorrowMode::Owned);
        let func = fb.build();
        let module = mb.build();
        let config = CodegenConfig::default();
        let mut e = Emitter {
            module: &module,
            config: &config,
            buf: String::new(),
            span_map: Vec::new(),
            line: 1,
            col: 1,
            indent: 0,
        };
        let ctx = FnCtx::new(&func);
        let local = BirExpr::new(
            BirExprKind::Local(id),
            ty.clone(),
            Span::new(FileId(0), 0, 0),
        );
        let unwrap = BirExpr::new(
            BirExprKind::UnwrapPtr {
                kind,
                expr: Box::new(local),
                mutable,
            },
            ty,
            Span::new(FileId(0), 0, 0),
        );
        e.emit_expr(&unwrap, &ctx, 0);
        e.buf
    }

    #[test]
    fn mutex_access_recovers_from_poison() {
        let copy = emit_unwrap(SmartPtrKind::ArcMutex, false, BirType::I32);
        assert!(
            copy.ends_with(".lock().unwrap_or_else(|e| e.into_inner())"),
            "{copy}"
        );
        let mutable = emit_unwrap(SmartPtrKind::ArcMutex, true, BirType::Str);
        assert!(mutable.starts_with('*'));
        assert!(
            mutable.ends_with(".lock().unwrap_or_else(|e| e.into_inner())"),
            "{mutable}"
        );
        let clone = emit_unwrap(SmartPtrKind::ArcMutex, false, BirType::Str);
        assert!(
            clone.ends_with(".lock().unwrap_or_else(|e| e.into_inner()).clone()"),
            "{clone}"
        );
    }

    #[test]
    fn rwlock_access_recovers_from_poison() {
        let write = emit_unwrap(SmartPtrKind::ArcRwLock, true, BirType::Str);
        assert!(
            write.ends_with(".write().unwrap_or_else(|e| e.into_inner())"),
            "{write}"
        );
        let read = emit_unwrap(SmartPtrKind::ArcRwLock, false, BirType::I32);
        assert!(
            read.ends_with(".read().unwrap_or_else(|e| e.into_inner())"),
            "{read}"
        );
        let clone = emit_unwrap(SmartPtrKind::ArcRwLock, false, BirType::Str);
        assert!(
            clone.ends_with(".read().unwrap_or_else(|e| e.into_inner()).clone()"),
            "{clone}"
        );
    }

    #[test]
    fn lock_emission_never_panics_on_poison() {
        for (kind, mutable, ty) in [
            (SmartPtrKind::ArcMutex, false, BirType::I32),
            (SmartPtrKind::ArcMutex, true, BirType::Str),
            (SmartPtrKind::ArcRwLock, true, BirType::Str),
            (SmartPtrKind::ArcRwLock, false, BirType::I32),
        ] {
            let out = emit_unwrap(kind, mutable, ty);
            assert!(!out.contains("lock().unwrap()"), "{out}");
            assert!(!out.contains("write().unwrap()"), "{out}");
            assert!(!out.contains("read().unwrap()"), "{out}");
        }
    }
}
