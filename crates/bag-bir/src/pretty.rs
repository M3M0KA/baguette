//! Deterministic human-readable pretty-printer for Baguette IR (BIR).
//!
//! Used for snapshot tests in `bag-lower` / `bag-ownership`, `tests/bir-fixtures`, and debugging.

use std::fmt::{self, Write};

use crate::ir::{
    BirCallee, BirEnum, BirExpr, BirExprKind, BirFn, BirFormatPart, BirLit, BirModule, BirPattern,
    BirPlace, BirProtocol, BirStmt, BirStmtKind, BirStruct, BirUnaryOp,
};
use crate::types::{BirType, GenericParam, SmartPtrKind, TraitBound};

/// Formats a complete [`BirModule`] into a deterministic textual representation.
pub fn pretty_print(module: &BirModule) -> String {
    let mut p = Printer::new();
    p.write_module(module);
    p.out
}

/// Formats a [`BirType`] deterministically.
pub fn format_type(ty: &BirType) -> String {
    match ty {
        BirType::Unit => "()".to_owned(),
        BirType::Never => "!".to_owned(),
        BirType::Bool => "bool".to_owned(),
        BirType::I8 => "i8".to_owned(),
        BirType::I16 => "i16".to_owned(),
        BirType::I32 => "i32".to_owned(),
        BirType::I64 => "i64".to_owned(),
        BirType::Isize => "isize".to_owned(),
        BirType::U8 => "u8".to_owned(),
        BirType::U16 => "u16".to_owned(),
        BirType::U32 => "u32".to_owned(),
        BirType::U64 => "u64".to_owned(),
        BirType::Usize => "usize".to_owned(),
        BirType::F32 => "f32".to_owned(),
        BirType::F64 => "f64".to_owned(),
        BirType::Char => "char".to_owned(),
        BirType::Str => "str".to_owned(),
        BirType::Option(inner) => format!("{}?", format_type(inner)),
        BirType::Result { ok, err } => format!("Result<{}, {}>", format_type(ok), format_type(err)),
        BirType::Tuple(elems) => {
            let inner: Vec<String> = elems.iter().map(format_type).collect();
            format!("({})", inner.join(", "))
        }
        BirType::List(elem) => format!("List<{}>", format_type(elem)),
        BirType::Dict { key, value } => {
            format!("Dict<{}, {}>", format_type(key), format_type(value))
        }
        BirType::Struct {
            name, type_args, ..
        }
        | BirType::Enum {
            name, type_args, ..
        } => {
            if type_args.is_empty() {
                name.clone()
            } else {
                let args: Vec<String> = type_args.iter().map(format_type).collect();
                format!("{name}[{}]", args.join(", "))
            }
        }
        BirType::TypeParam { name, .. } => name.clone(),
        BirType::FnPtr { params, ret } => {
            let ps: Vec<String> = params.iter().map(format_type).collect();
            format!("fn({}) -> {}", ps.join(", "), format_type(ret))
        }
        BirType::SmartPtr { kind, inner } => match kind {
            SmartPtrKind::None => format_type(inner),
            SmartPtrKind::Box => format!("Box<{}>", format_type(inner)),
            SmartPtrKind::Rc => format!("Rc<{}>", format_type(inner)),
            SmartPtrKind::RcRefCell => format!("Rc<RefCell<{}>>", format_type(inner)),
            SmartPtrKind::Arc => format!("Arc<{}>", format_type(inner)),
            SmartPtrKind::ArcMutex => format!("Arc<Mutex<{}>>", format_type(inner)),
            SmartPtrKind::ArcRwLock => format!("Arc<RwLock<{}>>", format_type(inner)),
        },
        BirType::Ref { mode, inner } => format!("{}{}", mode.as_prefix(), format_type(inner)),
        BirType::Named { name, type_args } => {
            if type_args.is_empty() {
                name.clone()
            } else {
                let args: Vec<String> = type_args.iter().map(format_type).collect();
                format!("{name}[{}]", args.join(", "))
            }
        }
        BirType::Future(output) => format!("Future[{}]", format_type(output)),
        BirType::Opaque(name) => name.clone(),
    }
}

/// Formats a list of generic parameters and their bounds (`T: Add + Display, U`).
pub fn format_generics(params: &[GenericParam]) -> String {
    params
        .iter()
        .map(|g| {
            if g.bounds.is_empty() {
                g.name.clone()
            } else {
                let bounds: Vec<String> = g.bounds.iter().map(format_trait_bound).collect();
                format!("{}: {}", g.name, bounds.join(" + "))
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn format_trait_bound(b: &TraitBound) -> String {
    if b.type_args.is_empty() {
        b.trait_name.clone()
    } else {
        let args: Vec<String> = b.type_args.iter().map(format_type).collect();
        format!("{}[{}]", b.trait_name, args.join(", "))
    }
}

struct Printer {
    out: String,
    indent: usize,
}

impl Printer {
    fn new() -> Self {
        Self {
            out: String::new(),
            indent: 0,
        }
    }

    fn pad(&mut self) {
        for _ in 0..self.indent {
            self.out.push_str("  ");
        }
    }

    fn write_module(&mut self, module: &BirModule) {
        let _ = writeln!(self.out, "module {} {{", module.name);
        self.indent += 1;

        for c in &module.consts {
            self.pad();
            let vis = if c.is_pub { "pub " } else { "" };
            let _ = writeln!(
                self.out,
                "{vis}const {}: {} = {};",
                c.name,
                format_type(&c.ty),
                format_expr(&c.value)
            );
        }
        for s in &module.structs {
            self.write_struct(s);
        }
        for e in &module.enums {
            self.write_enum(e);
        }
        for p in &module.protocols {
            self.write_protocol(p);
        }
        for func in &module.functions {
            self.write_fn(func);
        }
        for (code, _) in &module.inline_rust {
            self.pad();
            let _ = writeln!(self.out, "inline_rust {:?}", code);
        }

        self.indent -= 1;
        self.out.push_str("}\n");
    }

    fn write_struct(&mut self, s: &BirStruct) {
        if !s.derives.is_empty() {
            self.pad();
            let derives: Vec<&str> = s.derives.iter().map(|d| d.as_str()).collect();
            let _ = writeln!(self.out, "#[derive({})]", derives.join(", "));
        }
        self.pad();
        let vis = if s.is_pub { "pub " } else { "" };
        let _ = write!(self.out, "{vis}struct {}", s.name);
        if !s.generics.is_empty() {
            let _ = write!(self.out, "[{}]", format_generics(&s.generics));
        }
        self.out.push_str(" {\n");
        self.indent += 1;
        for field in &s.fields {
            self.pad();
            let fvis = if field.is_pub { "pub " } else { "" };
            let _ = writeln!(
                self.out,
                "{fvis}{}: {},",
                field.name,
                format_type(&field.ty)
            );
        }
        self.indent -= 1;
        self.pad();
        self.out.push_str("}\n");
    }

    fn write_enum(&mut self, e: &BirEnum) {
        if !e.derives.is_empty() {
            self.pad();
            let derives: Vec<&str> = e.derives.iter().map(|d| d.as_str()).collect();
            let _ = writeln!(self.out, "#[derive({})]", derives.join(", "));
        }
        self.pad();
        let vis = if e.is_pub { "pub " } else { "" };
        let _ = write!(self.out, "{vis}enum {}", e.name);
        if !e.generics.is_empty() {
            let _ = write!(self.out, "[{}]", format_generics(&e.generics));
        }
        self.out.push_str(" {\n");
        self.indent += 1;
        for v in &e.variants {
            self.pad();
            if v.fields.is_empty() {
                let _ = writeln!(self.out, "{},", v.name);
            } else {
                let fs: Vec<String> = v
                    .fields
                    .iter()
                    .map(|f| format!("{}: {}", f.name, format_type(&f.ty)))
                    .collect();
                let _ = writeln!(self.out, "{}({}),", v.name, fs.join(", "));
            }
        }
        self.indent -= 1;
        self.pad();
        self.out.push_str("}\n");
    }

    fn write_protocol(&mut self, p: &BirProtocol) {
        self.pad();
        let vis = if p.is_pub { "pub " } else { "" };
        let _ = write!(self.out, "{vis}protocol {}", p.name);
        if !p.generics.is_empty() {
            let _ = write!(self.out, "[{}]", format_generics(&p.generics));
        }
        self.out.push_str(" {\n");
        self.indent += 1;
        for m in &p.methods {
            self.pad();
            let _ = write!(self.out, "fn {}(", m.name);
            for (i, param) in m.params.iter().enumerate() {
                if i > 0 {
                    self.out.push_str(", ");
                }
                let _ = write!(
                    self.out,
                    "{}: {}{}",
                    param.name,
                    param.borrow.as_prefix(),
                    format_type(&param.ty)
                );
            }
            let _ = write!(self.out, ") -> {}", format_type(&m.ret_ty));
            if let Some(err) = &m.err_ty {
                let _ = write!(self.out, " raises {}", format_type(err));
            }
            self.out.push_str(";\n");
        }
        self.indent -= 1;
        self.pad();
        self.out.push_str("}\n");
    }

    fn write_fn(&mut self, func: &BirFn) {
        self.pad();
        let vis = if func.is_pub { "pub " } else { "" };
        let async_kw = if func.is_async { "async " } else { "" };
        let _ = write!(self.out, "{vis}{async_kw}fn {}", func.name);
        if !func.generics.is_empty() {
            let _ = write!(self.out, "[{}]", format_generics(&func.generics));
        }
        self.out.push('(');
        for (i, param) in func.params.iter().enumerate() {
            if i > 0 {
                self.out.push_str(", ");
            }
            let _ = write!(
                self.out,
                "{}/{}: {}{}",
                param.local,
                param.name,
                param.borrow.as_prefix(),
                format_type(&param.ty)
            );
        }
        let _ = write!(self.out, ") -> {}", format_type(&func.ret_ty));
        if let Some(err) = &func.err_ty {
            let _ = write!(self.out, " raises {}", format_type(err));
        }
        self.out.push_str(" {\n");
        self.indent += 1;

        for local in &func.locals {
            let is_param = func.params.iter().any(|p| p.local == local.id);
            if !is_param {
                self.pad();
                let mut_kw = if local.is_mut { "mut " } else { "" };
                let _ = writeln!(
                    self.out,
                    "local {mut_kw}{}/{}: {};",
                    local.id,
                    local.name,
                    format_type(&local.ty)
                );
            }
        }

        for stmt in &func.body {
            self.write_stmt(stmt);
        }

        self.indent -= 1;
        self.pad();
        self.out.push_str("}\n");
    }

    fn write_stmt(&mut self, stmt: &BirStmt) {
        self.pad();
        match &stmt.kind {
            BirStmtKind::Let { local, value } => {
                let _ = writeln!(self.out, "let {local} = {};", format_expr(value));
            }
            BirStmtKind::Assign { target, value } => {
                let _ = writeln!(
                    self.out,
                    "{} = {};",
                    format_place(target),
                    format_expr(value)
                );
            }
            BirStmtKind::AugAssign { target, op, value } => {
                let _ = writeln!(
                    self.out,
                    "{} {}= {};",
                    format_place(target),
                    op.as_str(),
                    format_expr(value)
                );
            }
            BirStmtKind::Expr(expr) => {
                let _ = writeln!(self.out, "{};", format_expr(expr));
            }
            BirStmtKind::Return(None) => {
                self.out.push_str("return;\n");
            }
            BirStmtKind::Return(Some(expr)) => {
                let _ = writeln!(self.out, "return {};", format_expr(expr));
            }
            BirStmtKind::Raise(expr) => {
                let _ = writeln!(self.out, "raise {};", format_expr(expr));
            }
            BirStmtKind::If {
                cond,
                then_body,
                else_body,
            } => {
                let _ = writeln!(self.out, "if {} {{", format_expr(cond));
                self.indent += 1;
                for s in then_body {
                    self.write_stmt(s);
                }
                self.indent -= 1;
                if else_body.is_empty() {
                    self.pad();
                    self.out.push_str("}\n");
                } else {
                    self.pad();
                    self.out.push_str("} else {\n");
                    self.indent += 1;
                    for s in else_body {
                        self.write_stmt(s);
                    }
                    self.indent -= 1;
                    self.pad();
                    self.out.push_str("}\n");
                }
            }
            BirStmtKind::While { cond, body } => {
                let _ = writeln!(self.out, "while {} {{", format_expr(cond));
                self.indent += 1;
                for s in body {
                    self.write_stmt(s);
                }
                self.indent -= 1;
                self.pad();
                self.out.push_str("}\n");
            }
            BirStmtKind::For {
                binding,
                iter,
                by_ref,
                body,
            } => {
                let _ = writeln!(
                    self.out,
                    "for {}{} in {} {{",
                    by_ref.as_prefix(),
                    binding,
                    format_expr(iter)
                );
                self.indent += 1;
                for s in body {
                    self.write_stmt(s);
                }
                self.indent -= 1;
                self.pad();
                self.out.push_str("}\n");
            }
            BirStmtKind::Match { scrutinee, arms } => {
                let _ = writeln!(self.out, "match {} {{", format_expr(scrutinee));
                self.indent += 1;
                for arm in arms {
                    self.pad();
                    let _ = write!(self.out, "{}", format_pattern(&arm.pattern));
                    if let Some(guard) = &arm.guard {
                        let _ = write!(self.out, " if {}", format_expr(guard));
                    }
                    self.out.push_str(" => {\n");
                    self.indent += 1;
                    for s in &arm.body {
                        self.write_stmt(s);
                    }
                    self.indent -= 1;
                    self.pad();
                    self.out.push_str("}\n");
                }
                self.indent -= 1;
                self.pad();
                self.out.push_str("}\n");
            }
            BirStmtKind::Break => self.out.push_str("break;\n"),
            BirStmtKind::Continue => self.out.push_str("continue;\n"),
            BirStmtKind::WithScope {
                binding,
                resource,
                body,
            } => {
                match binding {
                    Some(b) => {
                        let _ = writeln!(self.out, "with {b} = {} {{", format_expr(resource));
                    }
                    None => {
                        let _ = writeln!(self.out, "with {} {{", format_expr(resource));
                    }
                }
                self.indent += 1;
                for s in body {
                    self.write_stmt(s);
                }
                self.indent -= 1;
                self.pad();
                self.out.push_str("}\n");
            }
            BirStmtKind::Spawn { body, captured } => {
                let caps: Vec<String> = captured.iter().map(|c| c.to_string()).collect();
                let _ = writeln!(self.out, "spawn [{}] {{", caps.join(", "));
                self.indent += 1;
                for s in body {
                    self.write_stmt(s);
                }
                self.indent -= 1;
                self.pad();
                self.out.push_str("}\n");
            }
            BirStmtKind::UnsafeBlock { body } => {
                self.out.push_str("unsafe {\n");
                self.indent += 1;
                for s in body {
                    self.write_stmt(s);
                }
                self.indent -= 1;
                self.pad();
                self.out.push_str("}\n");
            }
            BirStmtKind::InlineRust { code } => {
                let _ = writeln!(self.out, "inline_rust {:?};", code);
            }
        }
    }
}

fn format_place(place: &BirPlace) -> String {
    match place {
        BirPlace::Local(id) => id.to_string(),
        BirPlace::Field { base, field } => format!("{}.{field}", format_place(base)),
        BirPlace::Index { base, index } => {
            format!("{}[{}]", format_place(base), format_expr(index))
        }
        BirPlace::Deref(inner) => format!("*({})", format_place(inner)),
    }
}

fn format_pattern(pat: &BirPattern) -> String {
    match pat {
        BirPattern::Wildcard => "_".to_owned(),
        BirPattern::Bind { local, mode } => format!("{}{local}", mode.as_prefix()),
        BirPattern::Literal(lit) => format_lit(lit),
        BirPattern::Tuple(elems) => {
            let parts: Vec<String> = elems.iter().map(format_pattern).collect();
            format!("({})", parts.join(", "))
        }
        BirPattern::Variant {
            enum_name,
            variant,
            fields,
        } => {
            if fields.is_empty() {
                format!("{enum_name}::{variant}")
            } else {
                let parts: Vec<String> = fields
                    .iter()
                    .map(|(n, p)| match n {
                        Some(name) => format!("{name}: {}", format_pattern(p)),
                        None => format_pattern(p),
                    })
                    .collect();
                format!("{enum_name}::{variant}({})", parts.join(", "))
            }
        }
        BirPattern::Struct {
            struct_name,
            fields,
        } => {
            let parts: Vec<String> = fields
                .iter()
                .map(|(n, p)| format!("{n}: {}", format_pattern(p)))
                .collect();
            format!("{struct_name} {{ {} }}", parts.join(", "))
        }
        BirPattern::Or(pats) => {
            let parts: Vec<String> = pats.iter().map(format_pattern).collect();
            parts.join(" | ")
        }
    }
}

fn format_lit(lit: &BirLit) -> String {
    match lit {
        BirLit::Unit => "()".to_owned(),
        BirLit::Bool(b) => b.to_string(),
        BirLit::Int(v) => v.to_string(),
        BirLit::Uint(v) => v.to_string(),
        BirLit::Float(v) => {
            let s = format!("{v}");
            if s.contains('.') || s.contains('e') || s.contains('E') {
                s
            } else {
                format!("{s}.0")
            }
        }
        BirLit::Char(c) => format!("{c:?}"),
        BirLit::Str(s) => format!("{s:?}"),
        BirLit::None => "None".to_owned(),
    }
}

/// Formats a [`BirExpr`] into a deterministic inline representation.
pub fn format_expr(expr: &BirExpr) -> String {
    match &expr.kind {
        BirExprKind::Lit(lit) => format_lit(lit),
        BirExprKind::Local(id) => id.to_string(),
        BirExprKind::Move(inner) => format!("move({})", format_expr(inner)),
        BirExprKind::Copy(inner) => format!("copy({})", format_expr(inner)),
        BirExprKind::Borrow(inner) => format!("&({})", format_expr(inner)),
        BirExprKind::MutBorrow(inner) => format!("&mut ({})", format_expr(inner)),
        BirExprKind::Clone { expr, implicit } => {
            if *implicit {
                format!("implicit_clone({})", format_expr(expr))
            } else {
                format!("clone({})", format_expr(expr))
            }
        }
        BirExprKind::WrapPtr {
            kind,
            expr,
            implicit,
        } => {
            let tag = if *implicit { "implicit_wrap" } else { "wrap" };
            format!("{tag}<{kind}>({})", format_expr(expr))
        }
        BirExprKind::UnwrapPtr {
            kind,
            expr,
            mutable,
        } => {
            let tag = if *mutable { "unwrap_mut" } else { "unwrap" };
            format!("{tag}<{kind}>({})", format_expr(expr))
        }
        BirExprKind::Unary { op, operand } => {
            let op_s = match op {
                BirUnaryOp::Neg => "-",
                BirUnaryOp::Not => "!",
                BirUnaryOp::BitNot => "~",
            };
            format!("({op_s}{})", format_expr(operand))
        }
        BirExprKind::Binary { op, lhs, rhs } => {
            format!(
                "({} {} {})",
                format_expr(lhs),
                op.as_str(),
                format_expr(rhs)
            )
        }
        BirExprKind::Cast { expr, target_ty } => {
            format!("({} as {})", format_expr(expr), format_type(target_ty))
        }
        BirExprKind::Call {
            callee,
            type_args,
            args,
        } => {
            let target = match callee {
                BirCallee::Fn(_, name) => name.clone(),
                BirCallee::Builtin(name) => format!("@builtin::{name}"),
                BirCallee::External(name) => format!("@ext::{name}"),
                BirCallee::Method { receiver, name } => {
                    format!("{}.{name}", format_expr(receiver))
                }
                BirCallee::Value(v) => format!("({})", format_expr(v)),
            };
            let targs = if type_args.is_empty() {
                String::new()
            } else {
                let ts: Vec<String> = type_args.iter().map(format_type).collect();
                format!("[{}]", ts.join(", "))
            };
            let a: Vec<String> = args.iter().map(format_expr).collect();
            format!("{target}{targs}({})", a.join(", "))
        }
        BirExprKind::StructInit { name, fields, .. } => {
            let fs: Vec<String> = fields
                .iter()
                .map(|(k, v)| format!("{k}: {}", format_expr(v)))
                .collect();
            format!("{name} {{ {} }}", fs.join(", "))
        }
        BirExprKind::EnumInit {
            enum_name,
            variant,
            fields,
            ..
        } => {
            if fields.is_empty() {
                format!("{enum_name}::{variant}")
            } else {
                let fs: Vec<String> = fields
                    .iter()
                    .map(|(k, v)| match k {
                        Some(name) => format!("{name}: {}", format_expr(v)),
                        None => format_expr(v),
                    })
                    .collect();
                format!("{enum_name}::{variant}({})", fs.join(", "))
            }
        }
        BirExprKind::Field { base, field } => format!("{}.{field}", format_expr(base)),
        BirExprKind::Index { base, index } => {
            format!("{}[{}]", format_expr(base), format_expr(index))
        }
        BirExprKind::Tuple(elems) => {
            let ps: Vec<String> = elems.iter().map(format_expr).collect();
            format!("({})", ps.join(", "))
        }
        BirExprKind::List(elems) => {
            let ps: Vec<String> = elems.iter().map(format_expr).collect();
            format!("[{}]", ps.join(", "))
        }
        BirExprKind::Dict(entries) => {
            let ps: Vec<String> = entries
                .iter()
                .map(|(k, v)| format!("{}: {}", format_expr(k), format_expr(v)))
                .collect();
            format!("{{{}}}", ps.join(", "))
        }
        BirExprKind::Format { parts } => {
            let ps: Vec<String> = parts
                .iter()
                .map(|p| match p {
                    BirFormatPart::Literal(s) => format!("{s:?}"),
                    BirFormatPart::Expr { expr, spec: None } => {
                        format!("{{{}}}", format_expr(expr))
                    }
                    BirFormatPart::Expr {
                        expr,
                        spec: Some(sp),
                    } => format!("{{{}:{sp}}}", format_expr(expr)),
                })
                .collect();
            format!("format({})", ps.join(", "))
        }
        BirExprKind::Some(inner) => format!("Some({})", format_expr(inner)),
        BirExprKind::Ok(inner) => format!("Ok({})", format_expr(inner)),
        BirExprKind::Err(inner) => format!("Err({})", format_expr(inner)),
        BirExprKind::TryPropagate(inner) => format!("try?({})", format_expr(inner)),
        BirExprKind::Await { inner } => format!("await({})", format_expr(inner)),
        BirExprKind::Raise(inner) => format!("raise({})", format_expr(inner)),
        BirExprKind::Range {
            start,
            end,
            inclusive,
        } => {
            let s = start.as_ref().map(|e| format_expr(e)).unwrap_or_default();
            let e = end.as_ref().map(|e| format_expr(e)).unwrap_or_default();
            let op = if *inclusive { "..=" } else { ".." };
            format!("({s}{op}{e})")
        }
        BirExprKind::IfExpr {
            cond,
            then_expr,
            else_expr,
        } => format!(
            "(if {} {{ {} }} else {{ {} }})",
            format_expr(cond),
            format_expr(then_expr),
            format_expr(else_expr)
        ),
        BirExprKind::Block { stmts, tail } => {
            let t = tail.as_ref().map(|e| format_expr(e)).unwrap_or_default();
            format!("block({} stmts; {t})", stmts.len())
        }
        BirExprKind::Spawn { captured, .. } => {
            let caps: Vec<String> = captured.iter().map(|c| c.to_string()).collect();
            format!("spawn([{}])", caps.join(", "))
        }
        BirExprKind::UnsafeBlock { tail, .. } => {
            let t = tail.as_ref().map(|e| format_expr(e)).unwrap_or_default();
            format!("unsafe({t})")
        }
        BirExprKind::Closure {
            params,
            ret_ty,
            body,
            is_move,
        } => {
            let mv = if *is_move { "move " } else { "" };
            let ps: Vec<String> = params
                .iter()
                .map(|(id, name, ty)| format!("{id}/{name}: {}", format_type(ty)))
                .collect();
            format!(
                "{mv}|{}| -> {} {{ {} }}",
                ps.join(", "),
                format_type(ret_ty),
                format_expr(body)
            )
        }
        BirExprKind::ExternalPath(path) => format!("@ext::{path}"),
        BirExprKind::InlineRust { code } => format!("inline_rust({code:?})"),
    }
}

impl fmt::Display for BirType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&format_type(self))
    }
}

impl fmt::Display for BirModule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&pretty_print(self))
    }
}

impl fmt::Display for BirFn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut p = Printer::new();
        p.write_fn(self);
        f.write_str(&p.out)
    }
}

impl fmt::Display for BirStmt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut p = Printer::new();
        p.write_stmt(self);
        f.write_str(&p.out)
    }
}

impl fmt::Display for BirExpr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&format_expr(self))
    }
}
