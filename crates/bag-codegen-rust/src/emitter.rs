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
    // ------------------------------------------------------------------------
    // Low-level writing & source-map tracking
    // ------------------------------------------------------------------------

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

    // ------------------------------------------------------------------------
    // Top-level module emission
    // ------------------------------------------------------------------------

    fn emit_all(&mut self) {
        self.write("// Generated by Baguette (bag-codegen-rust) for module `");
        self.write(&self.module.name);
        self.writeln("`");
        if self.config.link_extern_bag_std {
            self.writeln("extern crate bag_std;");
            self.writeln("#[allow(unused_imports)]");
            self.writeln("use bag_std::prelude::*;");
        } else {
            self.write(bag_std::EMBEDDED_PRELUDE);
        }
        self.write("\n");

        // Collect all FnIds owned by structs, enums, impls, or protocol defaults
        // so they are emitted ONLY inside their impl/trait blocks and never duplicated at top level.
        let mut method_fn_ids: HashSet<FnId> = HashSet::new();
        for s in &self.module.structs {
            for &id in &s.methods {
                method_fn_ids.insert(id);
            }
        }
        for en in &self.module.enums {
            for &id in &en.methods {
                method_fn_ids.insert(id);
            }
        }
        for imp in &self.module.impls {
            for &id in &imp.methods {
                method_fn_ids.insert(id);
            }
        }
        for proto in &self.module.protocols {
            for m in &proto.methods {
                if let Some(id) = m.default_body {
                    method_fn_ids.insert(id);
                }
            }
        }

        // Imports
        for imp in &self.module.imports {
            self.emit_import(imp);
        }
        if !self.module.imports.is_empty() {
            self.write("\n");
        }

        // Module-level inline Rust
        for (code, span) in &self.module.inline_rust {
            self.maybe_line_directive(*span);
            self.record_span(*span);
            self.writeln(code);
        }

        // Constants
        for c in &self.module.consts {
            self.emit_const(c);
            self.write("\n");
        }

        // Structs + inherent methods
        for s in &self.module.structs {
            self.emit_struct(s);
            self.write("\n");
        }

        // Enums + inherent methods
        for en in &self.module.enums {
            self.emit_enum(en);
            self.write("\n");
        }

        // Protocols (traits)
        for proto in &self.module.protocols {
            self.emit_protocol(proto);
            self.write("\n");
        }

        // Explicit impl blocks
        for imp in &self.module.impls {
            self.emit_impl(imp);
            self.write("\n");
        }

        // Free functions (excluding all method FnIds)
        for func in &self.module.functions {
            if method_fn_ids.contains(&func.id) {
                continue;
            }
            self.emit_fn(func, false);
            self.write("\n");
        }
    }

    fn emit_import(&mut self, imp: &BirImport) {
        if imp.path.is_empty() {
            return;
        }
        let reg = StdRegistry::global();
        // Skip built-in bag_std / std.<mod> imports (calls and consts emit canonical paths).
        if imp.path[0] == "bag_std" || imp.path[0] == "std" {
            return;
        }
        if imp.path.len() == 1 && reg.get_module(&imp.path[0]).is_some() {
            return;
        }
        // `import rust.<crate>[.<sub...>]` -> emit `use ::<crate>...;` when aliased or `from`-imported.
        if imp.path[0] == "rust" {
            if imp.path.len() < 2 {
                return;
            }
            let rust_segs = &imp.path[1..];
            if imp.wildcard {
                self.maybe_line_directive(imp.span);
                self.record_span(imp.span);
                self.writeln("#[allow(unused_imports)]");
                self.write("use ::");
                self.write(&rust_segs.join("::"));
                self.writeln("::*;");
            } else if !imp.items.is_empty() {
                self.maybe_line_directive(imp.span);
                self.record_span(imp.span);
                self.writeln("#[allow(unused_imports)]");
                self.write("use ::");
                self.write(&rust_segs.join("::"));
                self.write("::{");
                for (i, (item, alias)) in imp.items.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.write(item);
                    if let Some(a) = alias {
                        self.write(" as ");
                        self.write(a);
                    }
                }
                self.writeln("};");
            } else if let Some(alias) = &imp.alias {
                self.maybe_line_directive(imp.span);
                self.record_span(imp.span);
                self.writeln("#[allow(unused_imports)]");
                self.write("use ::");
                self.write(&rust_segs.join("::"));
                self.write(" as ");
                self.write(alias);
                self.writeln(";");
            }
            return;
        }
        self.maybe_line_directive(imp.span);
        self.record_span(imp.span);
        self.write("use ");
        self.write(&imp.path.join("::"));
        if imp.wildcard {
            self.write("::*");
        } else if !imp.items.is_empty() {
            self.write("::{");
            for (i, (item, alias)) in imp.items.iter().enumerate() {
                if i > 0 {
                    self.write(", ");
                }
                self.write(item);
                if let Some(a) = alias {
                    self.write(" as ");
                    self.write(a);
                }
            }
            self.write("}");
        } else if let Some(alias) = &imp.alias {
            self.write(" as ");
            self.write(alias);
        }
        self.writeln(";");
    }

    fn emit_const(&mut self, c: &BirConst) {
        self.maybe_line_directive(c.span);
        self.record_span(c.span);
        if c.is_pub {
            self.write("pub ");
        }
        self.write("const ");
        self.write(&c.name);
        self.write(": ");
        if c.ty == BirType::Str {
            self.write("&'static str");
        } else {
            self.emit_type(&c.ty);
        }
        self.write(" = ");
        if let BirExprKind::Lit(BirLit::Str(s)) = &c.value.kind {
            self.emit_str_lit(s);
        } else {
            let dummy_fn = BirFn {
                id: FnId(u32::MAX),
                name: String::new(),
                is_pub: false,
                is_async: false,
                generics: Vec::new(),
                params: Vec::new(),
                ret_ty: c.ty.clone(),
                err_ty: None,
                locals: Vec::new(),
                body: Vec::new(),
                span: c.span,
            };
            let ctx = FnCtx::new(&dummy_fn);
            self.emit_expr(&c.value, &ctx, 0);
        }
        self.writeln(";");
    }

    fn emit_derives(&mut self, derives: &[bag_bir::DeriveKind]) {
        if derives.is_empty() {
            return;
        }
        self.write_indent();
        self.write("#[derive(");
        for (i, d) in derives.iter().enumerate() {
            if i > 0 {
                self.write(", ");
            }
            self.write(d.as_str());
        }
        self.writeln(")]");
    }

    fn emit_struct(&mut self, s: &BirStruct) {
        self.maybe_line_directive(s.span);
        self.emit_derives(&s.derives);
        self.record_span(s.span);
        if s.is_pub {
            self.write("pub ");
        }
        self.write("struct ");
        self.write(&s.name);
        self.emit_generic_params(&s.generics);
        self.writeln(" {");
        self.indent += 1;
        for f in &s.fields {
            self.emit_field(f, true);
        }
        self.indent -= 1;
        self.writeln("}");

        if !s.methods.is_empty() {
            self.write("\nimpl");
            self.emit_generic_params(&s.generics);
            self.write(" ");
            self.write(&s.name);
            self.emit_generic_names(&s.generics);
            self.writeln(" {");
            self.indent += 1;
            for &fn_id in &s.methods {
                if let Some(func) = self.module.function(fn_id) {
                    self.emit_fn(func, false);
                }
            }
            self.indent -= 1;
            self.writeln("}");
        }

        if self.config.link_extern_bag_std && is_bir_struct_json_compatible(s, self.module) {
            self.emit_struct_json_impls(s);
        }
    }

    fn emit_field(&mut self, f: &BirField, allow_pub: bool) {
        self.write_indent();
        self.record_span(f.span);
        if allow_pub && f.is_pub {
            self.write("pub ");
        }
        self.write(&sanitize_ident(&f.name));
        self.write(": ");
        self.emit_type(&f.ty);
        self.writeln(",");
    }

    fn emit_enum(&mut self, en: &BirEnum) {
        self.maybe_line_directive(en.span);
        self.emit_derives(&en.derives);
        self.record_span(en.span);
        if en.is_pub {
            self.write("pub ");
        }
        self.write("enum ");
        self.write(&en.name);
        self.emit_generic_params(&en.generics);
        self.writeln(" {");
        self.indent += 1;
        for v in &en.variants {
            self.emit_variant(v);
        }
        self.indent -= 1;
        self.writeln("}");

        if !en.methods.is_empty() {
            self.write("\nimpl");
            self.emit_generic_params(&en.generics);
            self.write(" ");
            self.write(&en.name);
            self.emit_generic_names(&en.generics);
            self.writeln(" {");
            self.indent += 1;
            for &fn_id in &en.methods {
                if let Some(func) = self.module.function(fn_id) {
                    self.emit_fn(func, false);
                }
            }
            self.indent -= 1;
            self.writeln("}");
        }

        if self.config.link_extern_bag_std && is_bir_enum_json_compatible(en, self.module) {
            self.emit_enum_json_impls(en);
        }
    }

    fn emit_variant(&mut self, v: &BirVariant) {
        self.write_indent();
        self.record_span(v.span);
        self.write(&v.name);
        if !v.fields.is_empty() {
            let is_tuple = v
                .fields
                .iter()
                .all(|f| f.name.is_empty() || f.name.chars().all(|c| c.is_ascii_digit()));
            if is_tuple {
                self.write("(");
                for (i, f) in v.fields.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.emit_type(&f.ty);
                }
                self.write(")");
            } else {
                self.writeln(" {");
                self.indent += 1;
                for f in &v.fields {
                    self.emit_field(f, false);
                }
                self.indent -= 1;
                self.write_indent();
                self.write("}");
            }
        }
        self.writeln(",");
    }

    fn emit_protocol(&mut self, proto: &BirProtocol) {
        self.maybe_line_directive(proto.span);
        self.record_span(proto.span);
        if proto.is_pub {
            self.write("pub ");
        }
        self.write("trait ");
        self.write(&proto.name);
        self.emit_generic_params(&proto.generics);
        if !proto.super_traits.is_empty() {
            self.write(": ");
            for (i, st) in proto.super_traits.iter().enumerate() {
                if i > 0 {
                    self.write(" + ");
                }
                self.emit_trait_bound(st);
            }
        }
        self.writeln(" {");
        self.indent += 1;
        for m in &proto.methods {
            if let Some(default_id) = m.default_body {
                if let Some(func) = self.module.function(default_id) {
                    self.emit_fn(func, true);
                    continue;
                }
            }
            self.write_indent();
            self.record_span(m.span);
            self.write("fn ");
            self.write(&sanitize_ident(&m.name));
            self.emit_generic_params(&m.generics);
            self.write("(");
            for (i, p) in m.params.iter().enumerate() {
                if i > 0 {
                    self.write(", ");
                }
                self.emit_param(p, None, true);
            }
            self.write(")");
            self.emit_ret_sig(&m.ret_ty, m.err_ty.as_ref(), true);
            self.writeln(";");
        }
        self.indent -= 1;
        self.writeln("}");
    }

    fn emit_impl(&mut self, imp: &BirImpl) {
        self.maybe_line_directive(imp.span);
        self.record_span(imp.span);
        self.write("impl");
        self.emit_generic_params(&imp.generics);
        self.write(" ");
        let is_trait_impl = imp.protocol.is_some();
        if let Some(proto) = &imp.protocol {
            self.emit_trait_bound(proto);
            self.write(" for ");
        }
        self.emit_type(&imp.target_ty);
        self.writeln(" {");
        self.indent += 1;
        for &fn_id in &imp.methods {
            if let Some(func) = self.module.function(fn_id) {
                self.emit_fn(func, is_trait_impl);
            }
        }
        self.indent -= 1;
        self.writeln("}");
    }

    // ------------------------------------------------------------------------
    // Functions & Signatures
    // ------------------------------------------------------------------------

    fn emit_fn(&mut self, func: &BirFn, in_trait_or_trait_impl: bool) {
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

    fn emit_param(&mut self, p: &BirParam, ctx: Option<&FnCtx<'_>>, in_trait_or_trait_impl: bool) {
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

    fn emit_impl_fn_type(&mut self, params: &[BirType], ret: &BirType) {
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

    fn emit_ret_sig(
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

    // ------------------------------------------------------------------------
    // Types & Generics
    // ------------------------------------------------------------------------

    fn emit_generic_params(&mut self, generics: &[GenericParam]) {
        if generics.is_empty() {
            return;
        }
        self.write("<");
        for (i, g) in generics.iter().enumerate() {
            if i > 0 {
                self.write(", ");
            }
            self.write(&g.name);
            if !g.bounds.is_empty() {
                self.write(": ");
                for (j, b) in g.bounds.iter().enumerate() {
                    if j > 0 {
                        self.write(" + ");
                    }
                    self.emit_generic_trait_bound(b, &g.name);
                }
            }
        }
        self.write(">");
    }

    fn emit_generic_trait_bound(&mut self, bound: &TraitBound, param_name: &str) {
        self.write(&bound.trait_name);
        if !bound.type_args.is_empty() {
            self.write("<");
            for (i, arg) in bound.type_args.iter().enumerate() {
                if i > 0 {
                    self.write(", ");
                }
                self.emit_type(arg);
            }
            self.write(">");
        } else if is_std_ops_output_trait(&bound.trait_name) {
            self.write("<Output = ");
            self.write(param_name);
            self.write(">");
        }
    }

    fn emit_generic_names(&mut self, generics: &[GenericParam]) {
        if generics.is_empty() {
            return;
        }
        self.write("<");
        for (i, g) in generics.iter().enumerate() {
            if i > 0 {
                self.write(", ");
            }
            self.write(&g.name);
        }
        self.write(">");
    }

    fn emit_trait_bound(&mut self, bound: &TraitBound) {
        self.write(&bound.trait_name);
        if !bound.type_args.is_empty() {
            self.write("<");
            for (i, arg) in bound.type_args.iter().enumerate() {
                if i > 0 {
                    self.write(", ");
                }
                self.emit_type(arg);
            }
            self.write(">");
        }
    }

    fn emit_borrowed_type(&mut self, mode: BorrowMode, ty: &BirType) {
        match (mode, ty) {
            (BorrowMode::Owned, _) => self.emit_type(ty),
            (BorrowMode::SharedRef, BirType::Str) => self.write("&str"),
            (BorrowMode::SharedRef, _) => {
                self.write("&");
                self.emit_type(ty);
            }
            (BorrowMode::MutRef, _) => {
                self.write("&mut ");
                self.emit_type(ty);
            }
        }
    }

    fn emit_type(&mut self, ty: &BirType) {
        match ty {
            BirType::Unit => self.write("()"),
            BirType::Never => self.write("!"),
            BirType::Bool => self.write("bool"),
            BirType::I8 => self.write("i8"),
            BirType::I16 => self.write("i16"),
            BirType::I32 => self.write("i32"),
            BirType::I64 => self.write("i64"),
            BirType::Isize => self.write("isize"),
            BirType::U8 => self.write("u8"),
            BirType::U16 => self.write("u16"),
            BirType::U32 => self.write("u32"),
            BirType::U64 => self.write("u64"),
            BirType::Usize => self.write("usize"),
            BirType::F32 => self.write("f32"),
            BirType::F64 => self.write("f64"),
            BirType::Char => self.write("char"),
            BirType::Str => self.write("String"),
            BirType::Option(inner) => {
                self.write("Option<");
                self.emit_type(inner);
                self.write(">");
            }
            BirType::Result { ok, err } => {
                self.write("Result<");
                self.emit_type(ok);
                self.write(", ");
                self.emit_type(err);
                self.write(">");
            }
            BirType::Tuple(elems) => {
                self.write("(");
                for (i, e) in elems.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.emit_type(e);
                }
                if elems.len() == 1 {
                    self.write(",");
                }
                self.write(")");
            }
            BirType::List(elem) => {
                self.write("Vec<");
                self.emit_type(elem);
                self.write(">");
            }
            BirType::Dict { key, value } => {
                self.write("HashMap<");
                self.emit_type(key);
                self.write(", ");
                self.emit_type(value);
                self.write(">");
            }
            BirType::Struct {
                name, type_args, ..
            }
            | BirType::Enum {
                name, type_args, ..
            } => {
                self.write(name);
                if !type_args.is_empty() {
                    self.write("<");
                    for (i, a) in type_args.iter().enumerate() {
                        if i > 0 {
                            self.write(", ");
                        }
                        self.emit_type(a);
                    }
                    self.write(">");
                }
            }
            BirType::TypeParam { name, .. } => self.write(name),
            BirType::FnPtr { params, ret } => {
                self.write("fn(");
                for (i, p) in params.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.emit_type(p);
                }
                self.write(")");
                if **ret != BirType::Unit {
                    self.write(" -> ");
                    self.emit_type(ret);
                }
            }
            BirType::SmartPtr { kind, inner } => match kind {
                SmartPtrKind::None => self.emit_type(inner),
                SmartPtrKind::Box => {
                    self.write("Box<");
                    self.emit_type(inner);
                    self.write(">");
                }
                SmartPtrKind::Rc => {
                    self.write("Rc<");
                    self.emit_type(inner);
                    self.write(">");
                }
                SmartPtrKind::RcRefCell => {
                    self.write("Rc<RefCell<");
                    self.emit_type(inner);
                    self.write(">>");
                }
                SmartPtrKind::Arc => {
                    self.write("Arc<");
                    self.emit_type(inner);
                    self.write(">");
                }
                SmartPtrKind::ArcMutex => {
                    self.write("Arc<Mutex<");
                    self.emit_type(inner);
                    self.write(">>");
                }
                SmartPtrKind::ArcRwLock => {
                    self.write("Arc<RwLock<");
                    self.emit_type(inner);
                    self.write(">>");
                }
            },
            BirType::Ref { mode, inner } => self.emit_borrowed_type(*mode, inner),
            BirType::Future(inner) => {
                self.write("impl std::future::Future<Output = ");
                self.emit_type(inner);
                self.write(">");
            }
            BirType::Named { name, type_args } => {
                if let Some(spec) = StdRegistry::global().find_type(name) {
                    let mapped = self.map_bag_std_path(&spec.rust_path);
                    self.write(&mapped);
                } else {
                    self.write(name);
                }
                if !type_args.is_empty() {
                    self.write("<");
                    for (i, a) in type_args.iter().enumerate() {
                        if i > 0 {
                            self.write(", ");
                        }
                        self.emit_type(a);
                    }
                    self.write(">");
                }
            }
            BirType::Opaque(name) => {
                if name == "JoinHandle" {
                    self.write("std::thread::JoinHandle<()>");
                } else {
                    self.write(name);
                }
            }
        }
    }

    // ------------------------------------------------------------------------
    // Statements
    // ------------------------------------------------------------------------

    fn emit_stmt(&mut self, stmt: &BirStmt, ctx: &FnCtx<'_>) {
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

    fn emit_if_chain(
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

    fn emit_spawn_block(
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

    // ------------------------------------------------------------------------
    // Places & Patterns
    // ------------------------------------------------------------------------

    fn emit_place(&mut self, place: &BirPlace, ctx: &FnCtx<'_>) {
        match place {
            BirPlace::Local(id) => self.write(&ctx.local_name(*id)),
            BirPlace::Field { base, field } => {
                self.emit_place_for_field(base, ctx);
                self.write(".");
                self.write(&sanitize_ident(field));
            }
            BirPlace::Index { base, index } => {
                self.write("*bag_index_mut(&mut ");
                self.emit_place(base, ctx);
                self.write(", ");
                self.emit_expr(index, ctx, 0);
                self.write(")");
            }
            BirPlace::Deref(inner) => {
                if let BirPlace::Local(id) = inner.as_ref() {
                    let ptr = effective_ptr(ctx, *id);
                    match ptr {
                        SmartPtrKind::ArcMutex => {
                            self.write("*");
                            self.write(&ctx.local_name(*id));
                            self.write(".lock().unwrap()");
                            return;
                        }
                        SmartPtrKind::ArcRwLock => {
                            self.write("*");
                            self.write(&ctx.local_name(*id));
                            self.write(".write().unwrap()");
                            return;
                        }
                        SmartPtrKind::RcRefCell => {
                            self.write("*");
                            self.write(&ctx.local_name(*id));
                            self.write(".borrow_mut()");
                            return;
                        }
                        _ => {}
                    }
                }
                self.write("*");
                self.emit_place(inner, ctx);
            }
        }
    }

    fn emit_place_for_field(&mut self, place: &BirPlace, ctx: &FnCtx<'_>) {
        if let BirPlace::Deref(inner) = place {
            if let BirPlace::Local(id) = inner.as_ref() {
                match effective_ptr(ctx, *id) {
                    SmartPtrKind::ArcMutex => {
                        self.write(&ctx.local_name(*id));
                        self.write(".lock().unwrap()");
                        return;
                    }
                    SmartPtrKind::ArcRwLock => {
                        self.write(&ctx.local_name(*id));
                        self.write(".write().unwrap()");
                        return;
                    }
                    SmartPtrKind::RcRefCell => {
                        self.write(&ctx.local_name(*id));
                        self.write(".borrow_mut()");
                        return;
                    }
                    _ => {}
                }
            }
        }
        self.emit_place(place, ctx);
    }

    fn emit_pattern(&mut self, pat: &BirPattern, ctx: &FnCtx<'_>) {
        match pat {
            BirPattern::Wildcard => self.write("_"),
            BirPattern::Bind { local, mode } => {
                match mode {
                    BorrowMode::SharedRef => self.write("ref "),
                    BorrowMode::MutRef => self.write("ref mut "),
                    BorrowMode::Owned => {
                        if ctx.local_is_mut(*local) {
                            self.write("mut ");
                        }
                    }
                }
                self.write(&ctx.local_name(*local));
            }
            BirPattern::Literal(lit) => self.emit_lit(lit, true),
            BirPattern::Tuple(pats) => {
                self.write("(");
                for (i, p) in pats.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.emit_pattern(p, ctx);
                }
                if pats.len() == 1 {
                    self.write(",");
                }
                self.write(")");
            }
            BirPattern::Variant {
                enum_name,
                variant,
                fields,
            } => {
                if !enum_name.is_empty() {
                    self.write(enum_name);
                    self.write("::");
                }
                self.write(variant);
                if !fields.is_empty() {
                    let is_tuple = fields.iter().all(|(name, _)| name.is_none());
                    if is_tuple {
                        self.write("(");
                        for (i, (_, p)) in fields.iter().enumerate() {
                            if i > 0 {
                                self.write(", ");
                            }
                            self.emit_pattern(p, ctx);
                        }
                        self.write(")");
                    } else {
                        self.write(" { ");
                        for (i, (name, p)) in fields.iter().enumerate() {
                            if i > 0 {
                                self.write(", ");
                            }
                            if let Some(n) = name {
                                self.emit_named_field_pattern(n, p, ctx);
                            } else {
                                self.emit_pattern(p, ctx);
                            }
                        }
                        self.write(" }");
                    }
                }
            }
            BirPattern::Struct {
                struct_name,
                fields,
            } => {
                self.write(struct_name);
                self.write(" { ");
                for (i, (name, p)) in fields.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.emit_named_field_pattern(name, p, ctx);
                }
                self.write(" }");
            }
            BirPattern::Or(pats) => {
                for (i, p) in pats.iter().enumerate() {
                    if i > 0 {
                        self.write(" | ");
                    }
                    self.emit_pattern(p, ctx);
                }
            }
        }
    }

    fn emit_named_field_pattern(&mut self, field_name: &str, pat: &BirPattern, ctx: &FnCtx<'_>) {
        let sanitized = sanitize_ident(field_name);
        if let BirPattern::Bind { local, mode } = pat {
            if ctx.local_name(*local) == sanitized {
                match mode {
                    BorrowMode::SharedRef => self.write("ref "),
                    BorrowMode::MutRef => self.write("ref mut "),
                    BorrowMode::Owned => {
                        if ctx.local_is_mut(*local) {
                            self.write("mut ");
                        }
                    }
                }
                self.write(&sanitized);
                return;
            }
        }
        self.write(&sanitized);
        self.write(": ");
        self.emit_pattern(pat, ctx);
    }

    // ------------------------------------------------------------------------
    // Expressions
    // ------------------------------------------------------------------------

    /// `min_prec`: 0 = top-level (no parens needed), >0 = inside binary/unary/postfix.
    fn emit_expr(&mut self, expr: &BirExpr, ctx: &FnCtx<'_>, min_prec: u8) {
        self.record_span(expr.span);
        match &expr.kind {
            BirExprKind::Lit(lit) => self.emit_lit(lit, false),
            BirExprKind::Local(id) => self.write(&ctx.local_name(*id)),
            BirExprKind::Move(inner) | BirExprKind::Copy(inner) => {
                self.emit_expr(inner, ctx, min_prec);
            }
            BirExprKind::Borrow(inner) => {
                if let BirExprKind::Lit(BirLit::Str(s)) = &inner.kind {
                    self.emit_str_lit(s);
                } else {
                    let need_paren = min_prec > 12;
                    if need_paren {
                        self.write("(");
                    }
                    self.write("&");
                    self.emit_expr(inner, ctx, 13);
                    if need_paren {
                        self.write(")");
                    }
                }
            }
            BirExprKind::MutBorrow(inner) => {
                let need_paren = min_prec > 12;
                if need_paren {
                    self.write("(");
                }
                self.write("&mut ");
                self.emit_expr(inner, ctx, 13);
                if need_paren {
                    self.write(")");
                }
            }
            BirExprKind::Clone { expr: inner, .. } => {
                self.emit_receiver(inner, ctx);
                self.write(".clone()");
            }
            BirExprKind::WrapPtr {
                kind, expr: inner, ..
            } => match kind {
                SmartPtrKind::None => self.emit_expr(inner, ctx, min_prec),
                SmartPtrKind::Box => {
                    self.write("Box::new(");
                    self.emit_expr(inner, ctx, 0);
                    self.write(")");
                }
                SmartPtrKind::Rc => {
                    self.write("Rc::new(");
                    self.emit_expr(inner, ctx, 0);
                    self.write(")");
                }
                SmartPtrKind::RcRefCell => {
                    self.write("Rc::new(RefCell::new(");
                    self.emit_expr(inner, ctx, 0);
                    self.write("))");
                }
                SmartPtrKind::Arc => {
                    self.write("Arc::new(");
                    self.emit_expr(inner, ctx, 0);
                    self.write(")");
                }
                SmartPtrKind::ArcMutex => {
                    self.write("Arc::new(Mutex::new(");
                    self.emit_expr(inner, ctx, 0);
                    self.write("))");
                }
                SmartPtrKind::ArcRwLock => {
                    self.write("Arc::new(RwLock::new(");
                    self.emit_expr(inner, ctx, 0);
                    self.write("))");
                }
            },
            BirExprKind::UnwrapPtr {
                kind,
                expr: inner,
                mutable,
            } => {
                let copy = expr.ty.is_copy_primitive();
                match kind {
                    SmartPtrKind::None => self.emit_expr(inner, ctx, min_prec),
                    SmartPtrKind::Box => {
                        let need_paren = min_prec > 12;
                        if need_paren {
                            self.write("(");
                        }
                        self.write("*");
                        self.emit_expr(inner, ctx, 13);
                        if need_paren {
                            self.write(")");
                        }
                    }
                    SmartPtrKind::Rc | SmartPtrKind::Arc => {
                        if copy {
                            let need_paren = min_prec > 12;
                            if need_paren {
                                self.write("(");
                            }
                            self.write("*");
                            self.emit_expr(inner, ctx, 13);
                            if need_paren {
                                self.write(")");
                            }
                        } else {
                            self.emit_receiver(inner, ctx);
                            self.write(".as_ref()");
                        }
                    }
                    SmartPtrKind::RcRefCell => {
                        if *mutable {
                            self.write("*");
                            self.emit_receiver(inner, ctx);
                            self.write(".borrow_mut()");
                        } else if copy {
                            self.write("*");
                            self.emit_receiver(inner, ctx);
                            self.write(".borrow()");
                        } else {
                            self.emit_receiver(inner, ctx);
                            self.write(".borrow().clone()");
                        }
                    }
                    SmartPtrKind::ArcMutex => {
                        if copy || *mutable {
                            self.write("*");
                            self.emit_receiver(inner, ctx);
                            self.write(".lock().unwrap()");
                        } else {
                            self.emit_receiver(inner, ctx);
                            self.write(".lock().unwrap().clone()");
                        }
                    }
                    SmartPtrKind::ArcRwLock => {
                        if *mutable {
                            self.write("*");
                            self.emit_receiver(inner, ctx);
                            self.write(".write().unwrap()");
                        } else if copy {
                            self.write("*");
                            self.emit_receiver(inner, ctx);
                            self.write(".read().unwrap()");
                        } else {
                            self.emit_receiver(inner, ctx);
                            self.write(".read().unwrap().clone()");
                        }
                    }
                }
            }
            BirExprKind::Unary { op, operand } => {
                let need_paren = min_prec > 12;
                if need_paren {
                    self.write("(");
                }
                match op {
                    BirUnaryOp::Neg => self.write("-"),
                    BirUnaryOp::Not | BirUnaryOp::BitNot => self.write("!"),
                }
                self.emit_expr(operand, ctx, 13);
                if need_paren {
                    self.write(")");
                }
            }
            BirExprKind::Binary { op, lhs, rhs } => {
                // String concatenation
                if *op == BirBinOp::Add && expr.ty == BirType::Str {
                    self.write("bag_str_concat(");
                    self.emit_as_str_ref(lhs, ctx);
                    self.write(", ");
                    self.emit_as_str_ref(rhs, ctx);
                    self.write(")");
                    return;
                }
                // Floor division
                if *op == BirBinOp::FloorDiv {
                    match expr.ty {
                        BirType::I64 => {
                            self.write("bag_floor_div_i64(");
                            self.emit_expr(lhs, ctx, 0);
                            self.write(", ");
                            self.emit_expr(rhs, ctx, 0);
                            self.write(")");
                        }
                        BirType::F32 | BirType::F64 => {
                            self.write("(");
                            self.emit_expr(lhs, ctx, 10);
                            self.write(" / ");
                            self.emit_expr(rhs, ctx, 11);
                            self.write(").floor()");
                        }
                        _ => {
                            self.write("bag_floor_div_i32(");
                            self.emit_expr(lhs, ctx, 0);
                            self.write(", ");
                            self.emit_expr(rhs, ctx, 0);
                            self.write(")");
                        }
                    }
                    return;
                }
                // Exponentiation
                if *op == BirBinOp::Pow {
                    match expr.ty {
                        BirType::I64 => {
                            self.write("bag_pow_i64(");
                            self.emit_expr(lhs, ctx, 0);
                            self.write(", ");
                            self.emit_expr(rhs, ctx, 0);
                            self.write(")");
                        }
                        BirType::F32 | BirType::F64 => {
                            self.emit_receiver(lhs, ctx);
                            self.write(".powf(");
                            self.emit_expr(rhs, ctx, 0);
                            self.write(")");
                        }
                        _ => {
                            self.write("bag_pow_i32(");
                            self.emit_expr(lhs, ctx, 0);
                            self.write(", ");
                            self.emit_expr(rhs, ctx, 0);
                            self.write(")");
                        }
                    }
                    return;
                }

                let prec = binop_prec(*op);
                let need_paren = prec < min_prec;
                if need_paren {
                    self.write("(");
                }

                // String comparison: if one side is `&str` and the other is a string literal,
                // emit the literal as `&str` so `&str == &str` compiles cleanly.
                let is_cmp = matches!(
                    op,
                    BirBinOp::Eq
                        | BirBinOp::Ne
                        | BirBinOp::Lt
                        | BirBinOp::Le
                        | BirBinOp::Gt
                        | BirBinOp::Ge
                );
                if is_cmp && is_borrowed_str(lhs, ctx) {
                    self.emit_expr(lhs, ctx, prec);
                    self.write(" ");
                    self.write(op.as_str());
                    self.write(" ");
                    if let BirExprKind::Lit(BirLit::Str(s)) = &rhs.kind {
                        self.emit_str_lit(s);
                    } else {
                        self.emit_expr(rhs, ctx, prec + 1);
                    }
                } else if is_cmp && is_borrowed_str(rhs, ctx) {
                    if let BirExprKind::Lit(BirLit::Str(s)) = &lhs.kind {
                        self.emit_str_lit(s);
                    } else {
                        self.emit_expr(lhs, ctx, prec);
                    }
                    self.write(" ");
                    self.write(op.as_str());
                    self.write(" ");
                    self.emit_expr(rhs, ctx, prec + 1);
                } else {
                    self.emit_expr(lhs, ctx, prec);
                    self.write(" ");
                    self.write(op.as_str());
                    self.write(" ");
                    self.emit_expr(rhs, ctx, prec + 1);
                }

                if need_paren {
                    self.write(")");
                }
            }
            BirExprKind::Cast {
                expr: inner,
                target_ty,
            } => {
                let need_paren = min_prec > 11;
                if need_paren {
                    self.write("(");
                }
                self.emit_expr(inner, ctx, 12);
                self.write(" as ");
                self.emit_type(target_ty);
                if need_paren {
                    self.write(")");
                }
            }
            BirExprKind::Call {
                callee,
                type_args,
                args,
            } => self.emit_call(callee, type_args, args, ctx),
            BirExprKind::StructInit {
                name,
                type_args,
                fields,
                ..
            } => {
                self.write(name);
                self.emit_turbofish(type_args);
                self.write(" { ");
                for (i, (fname, fval)) in fields.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.write(&sanitize_ident(fname));
                    self.write(": ");
                    self.emit_expr(fval, ctx, 0);
                }
                self.write(" }");
            }
            BirExprKind::EnumInit {
                enum_name,
                variant,
                type_args,
                fields,
                ..
            } => {
                if !enum_name.is_empty() {
                    self.write(enum_name);
                    self.emit_turbofish(type_args);
                    self.write("::");
                }
                self.write(variant);
                if !fields.is_empty() {
                    let is_tuple = fields.iter().all(|(n, _)| n.is_none());
                    if is_tuple {
                        self.write("(");
                        for (i, (_, val)) in fields.iter().enumerate() {
                            if i > 0 {
                                self.write(", ");
                            }
                            self.emit_expr(val, ctx, 0);
                        }
                        self.write(")");
                    } else {
                        self.write(" { ");
                        for (i, (name, val)) in fields.iter().enumerate() {
                            if i > 0 {
                                self.write(", ");
                            }
                            if let Some(n) = name {
                                self.write(&sanitize_ident(n));
                                self.write(": ");
                            }
                            self.emit_expr(val, ctx, 0);
                        }
                        self.write(" }");
                    }
                }
            }
            BirExprKind::Field { base, field } => {
                self.emit_receiver(base, ctx);
                self.write(".");
                self.write(&sanitize_ident(field));
            }
            BirExprKind::Index { base, index } => {
                if is_dict_type(&base.ty) {
                    if expr.ty.is_copy_primitive() {
                        self.write("*");
                        self.emit_receiver(base, ctx);
                        self.write(".get(&");
                        self.emit_expr(index, ctx, 13);
                        self.write(").expect(\"key not found\")");
                    } else {
                        self.emit_receiver(base, ctx);
                        self.write(".get(&");
                        self.emit_expr(index, ctx, 13);
                        self.write(").expect(\"key not found\").clone()");
                    }
                } else if expr.ty.is_copy_primitive() {
                    self.write("*bag_index(&");
                    self.emit_expr(base, ctx, 13);
                    self.write(", ");
                    self.emit_expr(index, ctx, 0);
                    self.write(")");
                } else {
                    self.write("bag_index(&");
                    self.emit_expr(base, ctx, 13);
                    self.write(", ");
                    self.emit_expr(index, ctx, 0);
                    self.write(").clone()");
                }
            }
            BirExprKind::Tuple(elems) => {
                self.write("(");
                for (i, el) in elems.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.emit_expr(el, ctx, 0);
                }
                if elems.len() == 1 {
                    self.write(",");
                }
                self.write(")");
            }
            BirExprKind::List(elems) => {
                self.write("vec![");
                for (i, el) in elems.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.emit_expr(el, ctx, 0);
                }
                self.write("]");
            }
            BirExprKind::Dict(entries) => {
                if entries.is_empty() {
                    self.write("HashMap::new()");
                } else {
                    self.write("bag_dict_from([");
                    for (i, (k, v)) in entries.iter().enumerate() {
                        if i > 0 {
                            self.write(", ");
                        }
                        self.write("(");
                        self.emit_expr(k, ctx, 0);
                        self.write(", ");
                        self.emit_expr(v, ctx, 0);
                        self.write(")");
                    }
                    self.write("])");
                }
            }
            BirExprKind::Format { parts } => {
                self.write("format!(\"");
                let mut format_args: Vec<&BirExpr> = Vec::new();
                for part in parts {
                    match part {
                        BirFormatPart::Literal(lit) => {
                            for ch in lit.chars() {
                                match ch {
                                    '{' => self.write("{{"),
                                    '}' => self.write("}}"),
                                    _ => {
                                        let mut esc = String::new();
                                        let _ = write!(&mut esc, "{}", ch.escape_default());
                                        self.write(&esc);
                                    }
                                }
                            }
                        }
                        BirFormatPart::Expr { expr: e, spec } => {
                            self.write("{");
                            if let Some(sp) = spec {
                                self.write(":");
                                self.write(sp);
                            }
                            self.write("}");
                            format_args.push(e);
                        }
                    }
                }
                self.write("\"");
                for arg in format_args {
                    self.write(", ");
                    self.emit_expr(arg, ctx, 0);
                }
                self.write(")");
            }
            BirExprKind::Some(inner) => {
                self.write("Some(");
                self.emit_expr(inner, ctx, 0);
                self.write(")");
            }
            BirExprKind::Ok(inner) => {
                self.write("Result::Ok(");
                self.emit_expr(inner, ctx, 0);
                self.write(")");
            }
            BirExprKind::Err(inner) => {
                self.write("Result::Err(");
                self.emit_expr(inner, ctx, 0);
                self.write(")");
            }
            BirExprKind::TryPropagate(inner) => {
                self.emit_receiver(inner, ctx);
                self.write("?");
            }
            BirExprKind::Await { inner } => {
                self.write("(");
                self.emit_expr(inner, ctx, 0);
                self.write(").await");
            }
            BirExprKind::Raise(inner) => {
                if ctx.in_async_try {
                    self.write("match Result::Err::<std::convert::Infallible, _>(");
                    self.emit_expr(inner, ctx, 0);
                    self.write(")? {}");
                } else {
                    self.write("return Result::Err(");
                    self.emit_expr(inner, ctx, 0);
                    self.write(")");
                }
            }
            BirExprKind::Range {
                start,
                end,
                inclusive,
            } => {
                let need_paren = min_prec > 1;
                if need_paren {
                    self.write("(");
                }
                if let Some(s) = start {
                    self.emit_expr(s, ctx, 2);
                }
                if *inclusive {
                    self.write("..=");
                } else {
                    self.write("..");
                }
                if let Some(e) = end {
                    self.emit_expr(e, ctx, 2);
                }
                if need_paren {
                    self.write(")");
                }
            }
            BirExprKind::IfExpr {
                cond,
                then_expr,
                else_expr,
            } => {
                self.write("if ");
                self.emit_expr(cond, ctx, 0);
                self.write(" { ");
                self.emit_expr(then_expr, ctx, 0);
                self.write(" } else { ");
                self.emit_expr(else_expr, ctx, 0);
                self.write(" }");
            }
            BirExprKind::Block { stmts, tail } => {
                if self.try_emit_list_comp_collect(&expr.ty, stmts, tail.as_deref(), ctx) {
                    return;
                }
                if matches!(expr.ty, BirType::Result { .. }) {
                    if ctx.func.is_async {
                        // Inside an `async fn`, emit Result-typed blocks (e.g. `try:` bodies) as
                        // an awaited `async { ... }` block so `.await` and `?` both work while
                        // still borrowing outer locals without `move`.
                        self.writeln("{");
                        self.indent += 1;
                        self.write_indent();
                        self.write("let __bag_try_res: ");
                        self.emit_type(&expr.ty);
                        self.writeln(" = async {");
                        let block_ctx = FnCtx {
                            func: ctx.func,
                            local_names: ctx.local_names.clone(),
                            has_err: true,
                            in_async_try: true,
                        };
                        self.indent += 1;
                        for s in stmts {
                            self.emit_stmt(s, &block_ctx);
                        }
                        if let Some(t) = tail {
                            self.write_indent();
                            self.emit_expr(t, &block_ctx, 0);
                            self.write("\n");
                        }
                        self.indent -= 1;
                        self.write_indent();
                        self.writeln("}.await;");
                        self.write_indent();
                        self.writeln("__bag_try_res");
                        self.indent -= 1;
                        self.write_indent();
                        self.write("}");
                    } else {
                        // Emit Result-typed blocks (e.g. `try:` bodies) as an IIFE closure so
                        // `?` and `return Result::Err(...)` exit the block and are caught by an
                        // enclosing `match`, while still borrowing outer locals without `move`.
                        self.write("(|| -> ");
                        self.emit_type(&expr.ty);
                        self.writeln(" {");
                        let block_ctx = FnCtx {
                            func: ctx.func,
                            local_names: ctx.local_names.clone(),
                            has_err: true,
                            in_async_try: false,
                        };
                        self.indent += 1;
                        for s in stmts {
                            self.emit_stmt(s, &block_ctx);
                        }
                        if let Some(t) = tail {
                            self.write_indent();
                            self.emit_expr(t, &block_ctx, 0);
                            self.write("\n");
                        }
                        self.indent -= 1;
                        self.write_indent();
                        self.write("})()");
                    }
                } else {
                    self.writeln("{");
                    self.indent += 1;
                    for s in stmts {
                        self.emit_stmt(s, ctx);
                    }
                    if let Some(t) = tail {
                        self.write_indent();
                        self.emit_expr(t, ctx, 0);
                        self.write("\n");
                    }
                    self.indent -= 1;
                    self.write_indent();
                    self.write("}");
                }
            }
            BirExprKind::Spawn { body, captured } => {
                self.emit_spawn_block(body, captured, ctx, false);
            }
            BirExprKind::UnsafeBlock { body, tail } => {
                self.writeln("unsafe {");
                self.indent += 1;
                for s in body {
                    self.emit_stmt(s, ctx);
                }
                if let Some(t) = tail {
                    self.write_indent();
                    self.emit_expr(t, ctx, 0);
                    self.write("\n");
                }
                self.indent -= 1;
                self.write_indent();
                self.write("}");
            }
            BirExprKind::Closure {
                params,
                ret_ty,
                body,
                is_move,
            } => {
                if *is_move {
                    self.write("move ");
                }
                self.write("|");
                for (i, (lid, pname, pty)) in params.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    let local_name = ctx.local_name(*lid);
                    let display_name = if local_name.starts_with("__tmp_") && !pname.is_empty() {
                        sanitize_ident(pname)
                    } else {
                        local_name
                    };
                    self.write(&display_name);
                    if !matches!(pty, BirType::Opaque(s) if s.is_empty() || s == "_") {
                        self.write(": ");
                        self.emit_type(pty);
                    }
                }
                self.write("|");
                if *ret_ty != BirType::Unit {
                    self.write(" -> ");
                    self.emit_type(ret_ty);
                }
                let closure_ctx = FnCtx {
                    func: ctx.func,
                    local_names: ctx.local_names.clone(),
                    has_err: matches!(ret_ty, BirType::Result { .. }),
                    in_async_try: false,
                };
                self.write(" { ");
                if let BirExprKind::Block { stmts, tail } = &body.kind {
                    if !stmts.is_empty() {
                        self.write("\n");
                        self.indent += 1;
                        for s in stmts {
                            self.emit_stmt(s, &closure_ctx);
                        }
                        if let Some(t) = tail {
                            self.write_indent();
                            self.emit_expr(t, &closure_ctx, 0);
                            self.write("\n");
                        }
                        self.indent -= 1;
                        self.write_indent();
                    } else if let Some(t) = tail {
                        self.emit_expr(t, &closure_ctx, 0);
                        self.write(" ");
                    }
                } else {
                    self.emit_expr(body, &closure_ctx, 0);
                    self.write(" ");
                }
                self.write("}");
            }
            BirExprKind::ExternalPath(path) => {
                let mapped = self.map_bag_std_path(path);
                self.write(&mapped);
            }
            BirExprKind::InlineRust { code } => {
                self.write(code);
            }
        }
    }

    fn try_emit_list_comp_collect(
        &mut self,
        block_ty: &BirType,
        stmts: &[BirStmt],
        tail: Option<&BirExpr>,
        ctx: &FnCtx<'_>,
    ) -> bool {
        if !matches!(block_ty, BirType::List(_)) || stmts.len() != 2 {
            return false;
        }
        let BirStmtKind::Let {
            local: comp_local,
            value: init_val,
        } = &stmts[0].kind
        else {
            return false;
        };
        if !matches!(&init_val.kind, BirExprKind::List(elems) if elems.is_empty()) {
            return false;
        }
        let Some(tail_expr) = tail else {
            return false;
        };
        if expr_local_id(tail_expr) != Some(*comp_local) {
            return false;
        }
        let BirStmtKind::For {
            binding,
            iter,
            by_ref,
            body,
        } = &stmts[1].kind
        else {
            return false;
        };
        if body.len() != 1 {
            return false;
        }
        let BirStmtKind::Expr(BirExpr {
            kind:
                BirExprKind::Call {
                    callee: BirCallee::Method { receiver, name },
                    args,
                    ..
                },
            ..
        }) = &body[0].kind
        else {
            return false;
        };
        if name != "push"
            || args.len() != 1
            || expr_local_id(receiver) != Some(*comp_local)
            || expr_has_control_flow(&args[0])
        {
            return false;
        }

        let is_range = matches!(iter.kind, BirExprKind::Range { .. })
            || matches!(
                &iter.kind,
                BirExprKind::Call {
                    callee: BirCallee::Builtin(n),
                    ..
                } if n == "range" || n == "range_inclusive"
            );
        if !is_range && *by_ref != BorrowMode::Owned {
            return false;
        }

        self.write("(");
        self.emit_expr(iter, ctx, 0);
        self.write(")");
        if !is_range {
            self.write(".into_iter()");
        }
        self.write(".map(|");
        if ctx.local_is_mut(*binding) {
            self.write("mut ");
        }
        self.write(&ctx.local_name(*binding));
        self.write("| ");
        self.emit_expr(&args[0], ctx, 0);
        self.write(").collect::<");
        self.emit_type(block_ty);
        self.write(">()");
        true
    }

    fn emit_call(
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

    fn emit_builtin_call(&mut self, name: &str, args: &[BirExpr], ctx: &FnCtx<'_>) {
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

    /// Emits `expr` as a method/field/postfix receiver without unnecessary parens,
    /// unwrapping transparent ownership wrappers and smart-pointer guards cleanly.
    fn emit_receiver(&mut self, expr: &BirExpr, ctx: &FnCtx<'_>) {
        match &expr.kind {
            BirExprKind::Move(inner)
            | BirExprKind::Copy(inner)
            | BirExprKind::Borrow(inner)
            | BirExprKind::MutBorrow(inner) => self.emit_receiver(inner, ctx),
            BirExprKind::UnwrapPtr {
                kind,
                expr: inner,
                mutable,
            } => match kind {
                SmartPtrKind::None | SmartPtrKind::Box | SmartPtrKind::Rc | SmartPtrKind::Arc => {
                    self.emit_receiver(inner, ctx);
                }
                SmartPtrKind::RcRefCell => {
                    self.emit_receiver(inner, ctx);
                    if *mutable {
                        self.write(".borrow_mut()");
                    } else {
                        self.write(".borrow()");
                    }
                }
                SmartPtrKind::ArcMutex => {
                    self.emit_receiver(inner, ctx);
                    self.write(".lock().unwrap()");
                }
                SmartPtrKind::ArcRwLock => {
                    self.emit_receiver(inner, ctx);
                    if *mutable {
                        self.write(".write().unwrap()");
                    } else {
                        self.write(".read().unwrap()");
                    }
                }
            },
            BirExprKind::Local(_)
            | BirExprKind::Lit(_)
            | BirExprKind::Field { .. }
            | BirExprKind::Call { .. }
            | BirExprKind::Clone { .. }
            | BirExprKind::Tuple(_)
            | BirExprKind::List(_)
            | BirExprKind::Dict(_)
            | BirExprKind::StructInit { .. }
            | BirExprKind::EnumInit { .. }
            | BirExprKind::Format { .. }
            | BirExprKind::Some(_)
            | BirExprKind::Ok(_)
            | BirExprKind::Err(_)
            | BirExprKind::TryPropagate(_)
            | BirExprKind::WrapPtr { .. }
            | BirExprKind::Block { .. } => self.emit_expr(expr, ctx, 14),
            _ => {
                self.write("(");
                self.emit_expr(expr, ctx, 0);
                self.write(")");
            }
        }
    }

    fn emit_as_str_ref(&mut self, expr: &BirExpr, ctx: &FnCtx<'_>) {
        match &expr.kind {
            BirExprKind::Lit(BirLit::Str(s)) => self.emit_str_lit(s),
            BirExprKind::Borrow(inner) => {
                if let BirExprKind::Lit(BirLit::Str(s)) = &inner.kind {
                    self.emit_str_lit(s);
                } else {
                    self.emit_expr(expr, ctx, 0);
                }
            }
            _ if is_borrowed_str(expr, ctx) => self.emit_expr(expr, ctx, 0),
            _ => {
                self.write("&");
                self.emit_expr(expr, ctx, 13);
            }
        }
    }

    fn emit_turbofish(&mut self, type_args: &[BirType]) {
        if type_args.is_empty() {
            return;
        }
        self.write("::<");
        for (i, a) in type_args.iter().enumerate() {
            if i > 0 {
                self.write(", ");
            }
            self.emit_type(a);
        }
        self.write(">");
    }

    fn emit_lit(&mut self, lit: &BirLit, in_pattern: bool) {
        match lit {
            BirLit::Unit => self.write("()"),
            BirLit::Bool(b) => self.write(if *b { "true" } else { "false" }),
            BirLit::Int(v) => {
                let s = v.to_string();
                self.write(&s);
            }
            BirLit::Uint(v) => {
                let s = v.to_string();
                self.write(&s);
            }
            BirLit::Float(v) => {
                if v.is_nan() {
                    self.write("f64::NAN");
                } else if v.is_infinite() {
                    if v.is_sign_positive() {
                        self.write("f64::INFINITY");
                    } else {
                        self.write("f64::NEG_INFINITY");
                    }
                } else if v.fract() == 0.0 {
                    let s = format!("{v:.1}");
                    self.write(&s);
                } else {
                    let s = format!("{v}");
                    self.write(&s);
                }
            }
            BirLit::Char(c) => {
                let s = format!("'{}'", c.escape_debug());
                self.write(&s);
            }
            BirLit::Str(s) => {
                if in_pattern {
                    self.emit_str_lit(s);
                } else {
                    self.write("String::from(");
                    self.emit_str_lit(s);
                    self.write(")");
                }
            }
            BirLit::None => self.write("None"),
        }
    }

    fn emit_str_lit(&mut self, s: &str) {
        self.write("\"");
        let escaped: String = s.escape_debug().collect();
        self.write(&escaped);
        self.write("\"");
    }
}

// ============================================================================
// Pure helpers
// ============================================================================

fn binop_prec(op: BirBinOp) -> u8 {
    match op {
        BirBinOp::Or => 2,
        BirBinOp::And => 3,
        BirBinOp::Eq | BirBinOp::Ne | BirBinOp::Lt | BirBinOp::Le | BirBinOp::Gt | BirBinOp::Ge => {
            4
        }
        BirBinOp::BitOr => 5,
        BirBinOp::BitXor => 6,
        BirBinOp::BitAnd => 7,
        BirBinOp::Shl | BirBinOp::Shr => 8,
        BirBinOp::Add | BirBinOp::Sub => 9,
        BirBinOp::Mul | BirBinOp::Div | BirBinOp::FloorDiv | BirBinOp::Mod => 10,
        BirBinOp::Pow => 11,
    }
}

fn effective_ptr(ctx: &FnCtx<'_>, id: LocalId) -> SmartPtrKind {
    let p = ctx.local_ptr(id);
    if p.is_wrapped() {
        return p;
    }
    if let Some(BirType::SmartPtr { kind, .. }) = ctx.local_ty(id) {
        return *kind;
    }
    SmartPtrKind::None
}

fn peel_type(ty: &BirType) -> &BirType {
    match ty {
        BirType::Ref { inner, .. } | BirType::SmartPtr { inner, .. } => peel_type(inner),
        other => other,
    }
}

fn is_len_collection_type(ty: &BirType) -> bool {
    matches!(
        peel_type(ty),
        BirType::Str | BirType::List(_) | BirType::Dict { .. }
    )
}

fn is_dict_type(ty: &BirType) -> bool {
    match ty {
        BirType::Dict { .. } => true,
        BirType::Ref { inner, .. } => is_dict_type(inner),
        _ => false,
    }
}

fn is_dict_place(place: &BirPlace, ctx: &FnCtx<'_>) -> bool {
    match place {
        BirPlace::Local(id) => ctx.local_ty(*id).is_some_and(is_dict_type),
        _ => false,
    }
}

fn is_std_ops_output_trait(name: &str) -> bool {
    matches!(
        name,
        "Add"
            | "Sub"
            | "Mul"
            | "Div"
            | "Rem"
            | "BitAnd"
            | "BitOr"
            | "BitXor"
            | "Shl"
            | "Shr"
            | "Neg"
            | "Not"
            | "std::ops::Add"
            | "std::ops::Sub"
            | "std::ops::Mul"
            | "std::ops::Div"
            | "std::ops::Rem"
            | "std::ops::BitAnd"
            | "std::ops::BitOr"
            | "std::ops::BitXor"
            | "std::ops::Shl"
            | "std::ops::Shr"
            | "std::ops::Neg"
            | "std::ops::Not"
    )
}

fn is_borrowed_str(expr: &BirExpr, ctx: &FnCtx<'_>) -> bool {
    match &expr.ty {
        BirType::Ref {
            mode: BorrowMode::SharedRef,
            inner,
        } if **inner == BirType::Str => return true,
        _ => {}
    }
    match &expr.kind {
        BirExprKind::Local(id) => {
            ctx.local_ty(*id) == Some(&BirType::Str)
                && ctx.param_borrow(*id) == Some(BorrowMode::SharedRef)
        }
        BirExprKind::Move(inner) | BirExprKind::Copy(inner) => is_borrowed_str(inner, ctx),
        BirExprKind::Borrow(inner) => inner.ty == BirType::Str,
        _ => false,
    }
}

fn expr_local_id(expr: &BirExpr) -> Option<LocalId> {
    match &expr.kind {
        BirExprKind::Local(id) => Some(*id),
        BirExprKind::Move(inner)
        | BirExprKind::Copy(inner)
        | BirExprKind::Borrow(inner)
        | BirExprKind::MutBorrow(inner) => expr_local_id(inner),
        _ => None,
    }
}

fn expr_has_control_flow(expr: &BirExpr) -> bool {
    match &expr.kind {
        BirExprKind::TryPropagate(_) | BirExprKind::Await { .. } | BirExprKind::Raise(_) => true,
        BirExprKind::Unary { operand, .. }
        | BirExprKind::Cast { expr: operand, .. }
        | BirExprKind::Field { base: operand, .. }
        | BirExprKind::Move(operand)
        | BirExprKind::Copy(operand)
        | BirExprKind::Borrow(operand)
        | BirExprKind::MutBorrow(operand)
        | BirExprKind::Clone { expr: operand, .. }
        | BirExprKind::WrapPtr { expr: operand, .. }
        | BirExprKind::UnwrapPtr { expr: operand, .. }
        | BirExprKind::Some(operand)
        | BirExprKind::Ok(operand)
        | BirExprKind::Err(operand) => expr_has_control_flow(operand),
        BirExprKind::Binary { lhs, rhs, .. }
        | BirExprKind::Index {
            base: lhs,
            index: rhs,
        } => expr_has_control_flow(lhs) || expr_has_control_flow(rhs),
        BirExprKind::Call { callee, args, .. } => {
            let callee_cf = match callee {
                BirCallee::Method { receiver, .. } | BirCallee::Value(receiver) => {
                    expr_has_control_flow(receiver)
                }
                _ => false,
            };
            callee_cf || args.iter().any(expr_has_control_flow)
        }
        BirExprKind::StructInit { fields, .. } => {
            fields.iter().any(|(_, e)| expr_has_control_flow(e))
        }
        BirExprKind::EnumInit { fields, .. } => {
            fields.iter().any(|(_, e)| expr_has_control_flow(e))
        }
        BirExprKind::Tuple(es) | BirExprKind::List(es) => es.iter().any(expr_has_control_flow),
        BirExprKind::Dict(pairs) => pairs
            .iter()
            .any(|(k, v)| expr_has_control_flow(k) || expr_has_control_flow(v)),
        BirExprKind::Format { parts } => parts.iter().any(|p| match p {
            BirFormatPart::Literal(_) => false,
            BirFormatPart::Expr { expr, .. } => expr_has_control_flow(expr),
        }),
        BirExprKind::Range { start, end, .. } => {
            start.as_deref().is_some_and(expr_has_control_flow)
                || end.as_deref().is_some_and(expr_has_control_flow)
        }
        BirExprKind::IfExpr {
            cond,
            then_expr,
            else_expr,
        } => {
            expr_has_control_flow(cond)
                || expr_has_control_flow(then_expr)
                || expr_has_control_flow(else_expr)
        }
        BirExprKind::Block { .. } | BirExprKind::Spawn { .. } | BirExprKind::UnsafeBlock { .. } => {
            true
        }
        BirExprKind::Closure { .. } => true,
        BirExprKind::Lit(_)
        | BirExprKind::Local(_)
        | BirExprKind::ExternalPath(_)
        | BirExprKind::InlineRust { .. } => false,
    }
}

impl Emitter<'_> {
    fn map_bag_std_path(&self, path: &str) -> String {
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

    fn find_std_method_spec(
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

    fn emit_struct_json_impls(&mut self, s: &BirStruct) {
        self.write("\nimpl bag_std::json_traits::BagToJson for ");
        self.write(&s.name);
        self.writeln(" {");
        self.indent += 1;
        self.write_indent();
        self.writeln("fn to_json(&self) -> String {");
        self.indent += 1;
        self.write_indent();
        self.writeln("let mut __out = String::from(\"{\");");
        for (i, f) in s.fields.iter().enumerate() {
            if i > 0 {
                self.write_indent();
                self.writeln("__out.push(',');");
            }
            self.write_indent();
            let _ = writeln!(self.buf, "__out.push_str(\"\\\"{}\\\":\");", f.name);
            self.line += 1;
            self.col = 1;
            self.write_indent();
            let fname = sanitize_ident(&f.name);
            self.write("__out.push_str(&bag_std::json_traits::BagToJson::to_json(&self.");
            self.write(&fname);
            self.writeln("));");
        }
        self.write_indent();
        self.writeln("__out.push('}');");
        self.write_indent();
        self.writeln("__out");
        self.indent -= 1;
        self.write_indent();
        self.writeln("}");
        self.indent -= 1;
        self.writeln("}");

        self.write("\nimpl bag_std::json_traits::BagFromJson for ");
        self.write(&s.name);
        self.writeln(" {");
        self.indent += 1;
        self.write_indent();
        self.writeln("fn from_json(s: &str) -> Result<Self, bag_std::errors::JsonError> {");
        self.indent += 1;
        self.write_indent();
        self.writeln("let __fields = bag_std::json_traits::parse_json_object_fields(s)?;");
        self.write_indent();
        self.writeln("Result::Ok(Self {");
        self.indent += 1;
        for f in &s.fields {
            self.write_indent();
            let fname = sanitize_ident(&f.name);
            self.write(&fname);
            self.write(": bag_std::json_traits::BagFromJson::from_json(");
            if matches!(f.ty, BirType::Option(_)) {
                self.write("__fields.get(\"");
                self.write(&f.name);
                self.write("\").map(|v| v.as_str()).unwrap_or(\"null\")");
            } else {
                self.write("__fields.get(\"");
                self.write(&f.name);
                self.write("\").map(|v| v.as_str()).ok_or_else(|| bag_std::errors::JsonError::new(\"missing field `");
                self.write(&f.name);
                self.write("`\"))?");
            }
            self.writeln(")?,");
        }
        self.indent -= 1;
        self.write_indent();
        self.writeln("})");
        self.indent -= 1;
        self.write_indent();
        self.writeln("}");
        self.indent -= 1;
        self.writeln("}");
    }

    fn emit_enum_json_impls(&mut self, en: &BirEnum) {
        self.write("\nimpl bag_std::json_traits::BagToJson for ");
        self.write(&en.name);
        self.writeln(" {");
        self.indent += 1;
        self.write_indent();
        self.writeln("fn to_json(&self) -> String {");
        self.indent += 1;
        self.write_indent();
        self.writeln("match self {");
        self.indent += 1;
        for v in &en.variants {
            self.write_indent();
            self.write(&en.name);
            self.write("::");
            self.write(&v.name);
            if v.fields.is_empty() {
                self.write(" => bag_std::json_traits::escape_json_string(\"");
                self.write(&v.name);
                self.writeln("\"),");
            } else {
                let is_tuple = v
                    .fields
                    .iter()
                    .all(|f| f.name.is_empty() || f.name.chars().all(|c| c.is_ascii_digit()));
                if is_tuple {
                    self.write("(");
                    for i in 0..v.fields.len() {
                        if i > 0 {
                            self.write(", ");
                        }
                        let _ = write!(self.buf, "__v{i}");
                    }
                    self.writeln(") => {");
                    self.indent += 1;
                    self.write_indent();
                    self.write("let mut __out = String::from(\"{\\\"");
                    self.write(&v.name);
                    self.writeln("\\\":[\");");
                    for i in 0..v.fields.len() {
                        if i > 0 {
                            self.write_indent();
                            self.writeln("__out.push(',');");
                        }
                        self.write_indent();
                        let _ = writeln!(
                            self.buf,
                            "__out.push_str(&bag_std::json_traits::BagToJson::to_json(__v{i}));"
                        );
                        self.line += 1;
                        self.col = 1;
                    }
                    self.write_indent();
                    self.writeln("__out.push_str(\"]}\");");
                    self.write_indent();
                    self.writeln("__out");
                    self.indent -= 1;
                    self.write_indent();
                    self.writeln("}");
                } else {
                    self.write(" { ");
                    for (i, f) in v.fields.iter().enumerate() {
                        if i > 0 {
                            self.write(", ");
                        }
                        self.write(&sanitize_ident(&f.name));
                    }
                    self.writeln(" } => {");
                    self.indent += 1;
                    self.write_indent();
                    self.write("let mut __out = String::from(\"{\\\"");
                    self.write(&v.name);
                    self.writeln("\\\":{\");");
                    for (i, f) in v.fields.iter().enumerate() {
                        if i > 0 {
                            self.write_indent();
                            self.writeln("__out.push(',');");
                        }
                        self.write_indent();
                        let _ = writeln!(self.buf, "__out.push_str(\"\\\"{}\\\":\");", f.name);
                        self.line += 1;
                        self.col = 1;
                        self.write_indent();
                        let fname = sanitize_ident(&f.name);
                        self.write("__out.push_str(&bag_std::json_traits::BagToJson::to_json(");
                        self.write(&fname);
                        self.writeln("));");
                    }
                    self.write_indent();
                    self.writeln("__out.push_str(\"}}\");");
                    self.write_indent();
                    self.writeln("__out");
                    self.indent -= 1;
                    self.write_indent();
                    self.writeln("}");
                }
            }
        }
        self.indent -= 1;
        self.write_indent();
        self.writeln("}");
        self.indent -= 1;
        self.write_indent();
        self.writeln("}");
        self.indent -= 1;
        self.writeln("}");

        self.write("\nimpl bag_std::json_traits::BagFromJson for ");
        self.write(&en.name);
        self.writeln(" {");
        self.indent += 1;
        self.write_indent();
        self.writeln("fn from_json(s: &str) -> Result<Self, bag_std::errors::JsonError> {");
        self.indent += 1;
        self.write_indent();
        self.writeln("let __trimmed = s.trim();");
        self.write_indent();
        self.writeln("if __trimmed.starts_with('\"') {");
        self.indent += 1;
        self.write_indent();
        self.writeln("let __tag = bag_std::json_traits::parse_json_string(__trimmed)?;");
        self.write_indent();
        self.writeln("return match __tag.as_str() {");
        self.indent += 1;
        for v in &en.variants {
            if v.fields.is_empty() {
                self.write_indent();
                self.write("\"");
                self.write(&v.name);
                self.write("\" => Result::Ok(");
                self.write(&en.name);
                self.write("::");
                self.write(&v.name);
                self.writeln("),");
            }
        }
        self.write_indent();
        self.writeln("_ => Result::Err(bag_std::errors::JsonError::new(format!(\"unknown variant `{__tag}`\"))),");
        self.indent -= 1;
        self.write_indent();
        self.writeln("};");
        self.indent -= 1;
        self.write_indent();
        self.writeln("}");
        self.write_indent();
        self.writeln("let __obj = bag_std::json_traits::parse_json_object_fields(__trimmed)?;");
        for v in &en.variants {
            if v.fields.is_empty() {
                continue;
            }
            self.write_indent();
            self.write("if let Some(__raw) = __obj.get(\"");
            self.write(&v.name);
            self.writeln("\") {");
            self.indent += 1;
            let is_tuple = v
                .fields
                .iter()
                .all(|f| f.name.is_empty() || f.name.chars().all(|c| c.is_ascii_digit()));
            if is_tuple {
                self.write_indent();
                self.writeln(
                    "let __elems = bag_std::json_traits::parse_json_array_elements(__raw)?;",
                );
                self.write_indent();
                let _ = writeln!(
                    self.buf,
                    "if __elems.len() != {} {{ return Result::Err(bag_std::errors::JsonError::new(\"wrong variant arity\")); }}",
                    v.fields.len()
                );
                self.line += 1;
                self.col = 1;
                self.write_indent();
                self.write("return Result::Ok(");
                self.write(&en.name);
                self.write("::");
                self.write(&v.name);
                self.write("(");
                for i in 0..v.fields.len() {
                    if i > 0 {
                        self.write(", ");
                    }
                    let _ = write!(
                        self.buf,
                        "bag_std::json_traits::BagFromJson::from_json(&__elems[{i}])?"
                    );
                }
                self.writeln("));");
            } else {
                self.write_indent();
                self.writeln("let __fs = bag_std::json_traits::parse_json_object_fields(__raw)?;");
                self.write_indent();
                self.write("return Result::Ok(");
                self.write(&en.name);
                self.write("::");
                self.write(&v.name);
                self.writeln(" {");
                self.indent += 1;
                for f in &v.fields {
                    self.write_indent();
                    let fname = sanitize_ident(&f.name);
                    self.write(&fname);
                    self.write(": bag_std::json_traits::BagFromJson::from_json(__fs.get(\"");
                    self.write(&f.name);
                    self.write("\").map(|v| v.as_str()).ok_or_else(|| bag_std::errors::JsonError::new(\"missing variant field\"))?)?,");
                    self.write("\n");
                }
                self.indent -= 1;
                self.write_indent();
                self.writeln("});");
            }
            self.indent -= 1;
            self.write_indent();
            self.writeln("}");
        }
        self.write_indent();
        self.writeln(
            "Result::Err(bag_std::errors::JsonError::new(\"unknown enum variant in JSON\"))",
        );
        self.indent -= 1;
        self.write_indent();
        self.writeln("}");
        self.indent -= 1;
        self.writeln("}");
    }
}

fn is_bir_type_json_compatible(
    ty: &BirType,
    module: &BirModule,
    visited: &mut HashSet<String>,
) -> bool {
    match ty {
        BirType::Bool
        | BirType::I8
        | BirType::I16
        | BirType::I32
        | BirType::I64
        | BirType::Isize
        | BirType::U8
        | BirType::U16
        | BirType::U32
        | BirType::U64
        | BirType::Usize
        | BirType::F32
        | BirType::F64
        | BirType::Char
        | BirType::Str => true,
        BirType::Option(inner) | BirType::List(inner) => {
            is_bir_type_json_compatible(inner, module, visited)
        }
        BirType::SmartPtr {
            kind: SmartPtrKind::Box,
            inner,
        } => is_bir_type_json_compatible(inner, module, visited),
        BirType::Dict { key, value } => {
            **key == BirType::Str && is_bir_type_json_compatible(value, module, visited)
        }
        BirType::Struct {
            id,
            name,
            type_args,
        } => {
            if !type_args.is_empty() {
                return false;
            }
            if !visited.insert(name.clone()) {
                return true;
            }
            module.get_struct(*id).is_some_and(|s| {
                s.generics.is_empty()
                    && s.fields
                        .iter()
                        .all(|f| is_bir_type_json_compatible(&f.ty, module, visited))
            })
        }
        BirType::Enum {
            id,
            name,
            type_args,
        } => {
            if !type_args.is_empty() {
                return false;
            }
            if !visited.insert(name.clone()) {
                return true;
            }
            module.get_enum(*id).is_some_and(|e| {
                e.generics.is_empty()
                    && e.variants.iter().all(|v| {
                        v.fields
                            .iter()
                            .all(|f| is_bir_type_json_compatible(&f.ty, module, visited))
                    })
            })
        }
        _ => false,
    }
}

fn is_bir_struct_json_compatible(s: &BirStruct, module: &BirModule) -> bool {
    if !s.generics.is_empty() {
        return false;
    }
    let mut visited = HashSet::new();
    visited.insert(s.name.clone());
    s.fields
        .iter()
        .all(|f| is_bir_type_json_compatible(&f.ty, module, &mut visited))
}

fn is_bir_enum_json_compatible(en: &BirEnum, module: &BirModule) -> bool {
    if !en.generics.is_empty() {
        return false;
    }
    let mut visited = HashSet::new();
    visited.insert(en.name.clone());
    en.variants.iter().all(|v| {
        v.fields
            .iter()
            .all(|f| is_bir_type_json_compatible(&f.ty, module, &mut visited))
    })
}

fn contains_future_type(ty: &BirType) -> bool {
    match ty {
        BirType::Future(_) => true,
        BirType::Option(inner)
        | BirType::List(inner)
        | BirType::SmartPtr { inner, .. }
        | BirType::Ref { inner, .. } => contains_future_type(inner),
        BirType::Result { ok, err } => contains_future_type(ok) || contains_future_type(err),
        BirType::Dict { key, value } => contains_future_type(key) || contains_future_type(value),
        BirType::Tuple(elems) => elems.iter().any(contains_future_type),
        BirType::Struct { type_args, .. }
        | BirType::Enum { type_args, .. }
        | BirType::Named { type_args, .. } => type_args.iter().any(contains_future_type),
        _ => false,
    }
}

fn stmts_have_direct_return_or_raise(stmts: &[BirStmt]) -> bool {
    stmts.iter().any(|s| match &s.kind {
        BirStmtKind::Return(_) | BirStmtKind::Raise(_) => true,
        BirStmtKind::If {
            then_body,
            else_body,
            ..
        } => {
            stmts_have_direct_return_or_raise(then_body)
                || stmts_have_direct_return_or_raise(else_body)
        }
        BirStmtKind::While { body, .. }
        | BirStmtKind::For { body, .. }
        | BirStmtKind::WithScope { body, .. }
        | BirStmtKind::UnsafeBlock { body } => stmts_have_direct_return_or_raise(body),
        BirStmtKind::Match { arms, .. } => arms
            .iter()
            .any(|a| stmts_have_direct_return_or_raise(&a.body)),
        _ => false,
    })
}

fn sanitize_ident(name: &str) -> String {
    match name {
        "as" | "async" | "await" | "break" | "const" | "continue" | "dyn" | "else" | "enum"
        | "extern" | "false" | "fn" | "for" | "if" | "impl" | "in" | "let" | "loop" | "match"
        | "mod" | "move" | "mut" | "pub" | "ref" | "return" | "static" | "struct" | "trait"
        | "true" | "type" | "unsafe" | "use" | "where" | "while" | "abstract" | "become"
        | "box" | "do" | "final" | "macro" | "override" | "priv" | "try" | "typeof" | "unsized"
        | "virtual" | "yield" => format!("r#{name}"),
        "self" | "Self" | "super" | "crate" => format!("{name}_"),
        _ => name.to_owned(),
    }
}
