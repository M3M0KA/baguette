//! LSP IDE intelligence features: hover, inlay hints, go-to-definition, document symbols,
//! and formatting.

use bag_ast::{
    Block, ExprId, ExprKind, FnDecl, ItemId, ItemKind, PatternId, PatternKind, StmtId, StmtKind,
    TypeId, TypeKind,
};
use bag_bir::{
    format_generics, format_type, BirFn, BirLocal, BirParam, BirType, BorrowMode, SmartPtrKind,
};
use bag_fmt::FormatOptions;
use bag_resolve::{DefId, DefInfo, DefKind};
use bag_span::Span;

use crate::analysis::AnalyzedDocument;
use crate::json::JsonValue;
use crate::position::{
    full_document_range, offset_to_position, position_to_offset, span_to_range, LspPosition,
    LspRange,
};

// LSP SymbolKind constants (LSP 3.17).
const SYMBOL_METHOD: u32 = 6;
const SYMBOL_FIELD: u32 = 8;
const SYMBOL_ENUM: u32 = 10;
const SYMBOL_INTERFACE: u32 = 11;
const SYMBOL_FUNCTION: u32 = 12;
const SYMBOL_CONSTANT: u32 = 14;
const SYMBOL_OBJECT: u32 = 19;
const SYMBOL_ENUM_MEMBER: u32 = 22;
const SYMBOL_STRUCT: u32 = 23;
const SYMBOL_TYPE_PARAMETER: u32 = 26;

// LSP InlayHintKind::Type = 1.
const INLAY_HINT_TYPE: u32 = 1;

// ============================================================================
// Hover (`textDocument/hover`)
// ============================================================================

/// Computes a Markdown hover card at `pos`, or `None` if nothing hoverable is under the cursor.
pub fn hover(doc: &AnalyzedDocument, pos: LspPosition) -> Option<JsonValue> {
    let offset = position_to_offset(&doc.file, pos);
    let target = find_hover_target(doc, offset)?;

    let (markdown, span) = match target {
        HoverTarget::Def { def_id, span } => (format_def_hover(doc, def_id)?, span),
        HoverTarget::Expr { expr_id, span } => {
            if let Some(&def_id) = doc.resolved.expr_resolutions.get(&expr_id) {
                (format_def_hover(doc, def_id)?, span)
            } else if let Some(&method_def) = doc.typed.method_resolutions.get(&expr_id) {
                (format_def_hover(doc, method_def)?, span)
            } else {
                let ty = doc.typed.expr_types.get(&expr_id)?;
                let md = format!("```baguette\n{}\n```", format_type(ty));
                (md, span)
            }
        }
        HoverTarget::FieldAccess {
            struct_name,
            field_name,
            field_ty,
            ptr,
            span,
        } => {
            let mut md = format!(
                "```baguette\n(field) {struct_name}.{field_name}: {}\n```",
                format_type(&field_ty)
            );
            if ptr.is_wrapped() {
                md.push_str(&format!("\n\nSmart pointer: `{ptr}`"));
            }
            (md, span)
        }
        HoverTarget::Type { type_id, span } => {
            if let Some(&def_id) = doc.resolved.type_resolutions.get(&type_id) {
                (format_def_hover(doc, def_id)?, span)
            } else {
                let text = doc.file.slice(span)?;
                (format!("```baguette\ntype {text}\n```"), span)
            }
        }
        HoverTarget::Pattern { pat_id, span } => {
            if let Some(&def_id) = doc.resolved.pattern_resolutions.get(&pat_id) {
                (format_def_hover(doc, def_id)?, span)
            } else {
                let ty = doc.typed.pattern_types.get(&pat_id)?;
                (format!("```baguette\n{}\n```", format_type(ty)), span)
            }
        }
    };

    Some(JsonValue::object([
        (
            "contents",
            JsonValue::object([
                ("kind", JsonValue::from("markdown")),
                ("value", JsonValue::from(markdown)),
            ]),
        ),
        ("range", span_to_range(&doc.file, span).to_json()),
    ]))
}

enum HoverTarget {
    Def {
        def_id: DefId,
        span: Span,
    },
    Expr {
        expr_id: ExprId,
        span: Span,
    },
    FieldAccess {
        struct_name: String,
        field_name: String,
        field_ty: BirType,
        ptr: SmartPtrKind,
        span: Span,
    },
    Type {
        type_id: TypeId,
        span: Span,
    },
    Pattern {
        pat_id: PatternId,
        span: Span,
    },
}

fn find_hover_target(doc: &AnalyzedDocument, offset: u32) -> Option<HoverTarget> {
    // 1. Check for a field/method access whose cursor is specifically on the `.field` segment.
    if let Some(hit) = find_field_or_method_at_offset(doc, offset) {
        match hit {
            FieldOrMethodHit::Method { def_id, span } => {
                return Some(HoverTarget::Def { def_id, span });
            }
            FieldOrMethodHit::Field {
                struct_name,
                field_name,
                field_ty,
                ptr,
                span,
                ..
            } => {
                return Some(HoverTarget::FieldAccess {
                    struct_name,
                    field_name,
                    field_ty,
                    ptr,
                    span,
                });
            }
        }
    }

    // 2. Smallest enclosing AST node across declarations (name spans), expressions, patterns, types.
    let mut best: Option<(bool, u32, HoverTarget)> = None;

    // Declaration name spans (items, methods, params, fields, variants, locals).
    for def in &doc.resolved.defs {
        if def.span.is_dummy() || def.kind == DefKind::Builtin {
            continue;
        }
        let name_span = def_name_span(doc, def);
        if let Some(strict) = span_match(name_span, offset) {
            consider_candidate(
                &mut best,
                strict,
                name_span.len(),
                HoverTarget::Def {
                    def_id: def.id,
                    span: name_span,
                },
            );
        }
    }

    // Expressions.
    for idx in 0..doc.arena.expr_count() {
        let id = ExprId(idx as u32);
        let expr = doc.arena.expr(id);
        if let Some(strict) = span_match(expr.span, offset) {
            // Skip container expressions if they don't add resolution/type specificity beyond children,
            // but smallest-len naturally prefers leaf nodes (`Ident`, `Literal`, etc.).
            consider_candidate(
                &mut best,
                strict,
                expr.span.len(),
                HoverTarget::Expr {
                    expr_id: id,
                    span: expr.span,
                },
            );
        }
    }

    // Patterns.
    for idx in 0..doc.arena.pattern_count() {
        let id = PatternId(idx as u32);
        let pat = doc.arena.pattern(id);
        if let Some(strict) = span_match(pat.span, offset) {
            consider_candidate(
                &mut best,
                strict,
                pat.span.len(),
                HoverTarget::Pattern {
                    pat_id: id,
                    span: pat.span,
                },
            );
        }
    }

    // Type annotations.
    for idx in 0..doc.arena.type_count() {
        let id = TypeId(idx as u32);
        let ty = doc.arena.ty(id);
        if let Some(strict) = span_match(ty.span, offset) {
            consider_candidate(
                &mut best,
                strict,
                ty.span.len(),
                HoverTarget::Type {
                    type_id: id,
                    span: ty.span,
                },
            );
        }
    }

    best.map(|(_, _, target)| target)
}

fn format_def_hover(doc: &AnalyzedDocument, def_id: DefId) -> Option<String> {
    let def = doc.resolved.def(def_id);
    match def.kind {
        DefKind::Fn | DefKind::Method => {
            if let Some(bir_fn) = find_bir_fn_for_def(doc, def) {
                let sig = format_bir_fn_sig(bir_fn);
                let mut md = format!("```baguette\n{sig}\n```");
                let borrow_notes = format_fn_borrow_notes(bir_fn);
                if !borrow_notes.is_empty() {
                    md.push_str("\n\n");
                    md.push_str(&borrow_notes);
                }
                Some(md)
            } else if let Some(fn_sig) = doc.typed.fn_sigs.get(&def_id) {
                let sig = format_typed_fn_sig(fn_sig);
                Some(format!("```baguette\n{sig}\n```"))
            } else {
                Some(format!("```baguette\ndef {}\n```", def.name))
            }
        }
        DefKind::Param | DefKind::SelfParam => {
            if let Some((bir_param, bir_local)) = find_bir_param_for_def(doc, def) {
                let ty_str = format_param_type(&bir_param.ty, bir_param.borrow);
                let mut_kw = if bir_local.is_some_and(|l| l.is_mut) {
                    "mut "
                } else {
                    ""
                };
                let mut md = format!(
                    "```baguette\n(parameter) {mut_kw}{}: {ty_str}\n```",
                    bir_param.name
                );
                md.push_str(&format!(
                    "\n\nBorrow mode: `{}`",
                    borrow_mode_description(bir_param.borrow)
                ));
                if let Some(ptr) = bir_local
                    .map(|l| l.ptr)
                    .filter(|p| p.is_wrapped())
                    .or_else(|| smart_ptr_in_type(&bir_param.ty))
                {
                    md.push_str(&format!("\n\nSmart pointer: `{ptr}`"));
                }
                Some(md)
            } else if let Some(ty) = doc.typed.def_types.get(&def_id) {
                Some(format!(
                    "```baguette\n(parameter) {}: {}\n```",
                    def.name,
                    format_type(ty)
                ))
            } else {
                Some(format!("```baguette\n(parameter) {}\n```", def.name))
            }
        }
        DefKind::Local => {
            if let Some(bir_local) = find_bir_local_for_def(doc, def) {
                let mut_kw = if bir_local.is_mut { "mut " } else { "" };
                let ty_str = format_local_type(&bir_local.ty, bir_local.ptr);
                let mut md = format!(
                    "```baguette\n(local) {mut_kw}{}: {ty_str}\n```",
                    bir_local.name
                );
                if bir_local.is_mut {
                    md.push_str("\n\nMutability: `mut` (inferred)");
                }
                let ptr = if bir_local.ptr.is_wrapped() {
                    Some(bir_local.ptr)
                } else {
                    smart_ptr_in_type(&bir_local.ty)
                };
                if let Some(p) = ptr {
                    md.push_str(&format!("\n\nSmart pointer: `{p}`"));
                }
                Some(md)
            } else if let Some(ty) = doc.typed.def_types.get(&def_id) {
                Some(format!(
                    "```baguette\n(local) {}: {}\n```",
                    def.name,
                    format_type(ty)
                ))
            } else {
                Some(format!("```baguette\n(local) {}\n```", def.name))
            }
        }
        DefKind::Struct => {
            if let Some(bir) = &doc.bir {
                if let Some(s) = bir.structs.iter().find(|s| s.span == def.span || s.name == def.name) {
                    let mut head = String::new();
                    if s.is_pub {
                        head.push_str("pub ");
                    }
                    head.push_str("struct ");
                    head.push_str(&s.name);
                    if !s.generics.is_empty() {
                        head.push('[');
                        head.push_str(&format_generics(&s.generics));
                        head.push(']');
                    }
                    let mut md = format!("```baguette\n{head}\n```");
                    if !s.derives.is_empty() {
                        let derives: Vec<&str> = s.derives.iter().map(|d| d.as_str()).collect();
                        md.push_str(&format!("\n\nAuto-derives: `{}`", derives.join(", ")));
                    }
                    return Some(md);
                }
            }
            if let Some(s) = doc.typed.structs.get(&def_id) {
                let vis = if s.is_pub { "pub " } else { "" };
                let gens = if s.generics.is_empty() {
                    String::new()
                } else {
                    format!("[{}]", format_generics(&s.generics))
                };
                return Some(format!("```baguette\n{vis}struct {}{gens}\n```", s.name));
            }
            Some(format!("```baguette\nstruct {}\n```", def.name))
        }
        DefKind::Enum => {
            if let Some(bir) = &doc.bir {
                if let Some(e) = bir.enums.iter().find(|e| e.span == def.span || e.name == def.name) {
                    let vis = if e.is_pub { "pub " } else { "" };
                    let gens = if e.generics.is_empty() {
                        String::new()
                    } else {
                        format!("[{}]", format_generics(&e.generics))
                    };
                    let mut md = format!("```baguette\n{vis}enum {}{gens}\n```", e.name);
                    if !e.derives.is_empty() {
                        let derives: Vec<&str> = e.derives.iter().map(|d| d.as_str()).collect();
                        md.push_str(&format!("\n\nAuto-derives: `{}`", derives.join(", ")));
                    }
                    return Some(md);
                }
            }
            Some(format!("```baguette\nenum {}\n```", def.name))
        }
        DefKind::Variant => {
            let parent_name = def
                .parent
                .map(|p| doc.resolved.def(p).name.as_str())
                .unwrap_or("");
            if let Some(ty) = doc.typed.def_types.get(&def_id) {
                Some(format!(
                    "```baguette\n(variant) {parent_name}::{}: {}\n```",
                    def.name,
                    format_type(ty)
                ))
            } else {
                Some(format!("```baguette\n(variant) {parent_name}::{}\n```", def.name))
            }
        }
        DefKind::Field => {
            let parent_name = def
                .parent
                .map(|p| doc.resolved.def(p).name.as_str())
                .unwrap_or("");
            if let Some(bir) = &doc.bir {
                if let Some(s) = bir.structs.iter().find(|s| s.name == parent_name) {
                    if let Some(f) = s.fields.iter().find(|f| f.name == def.name) {
                        let mut md = format!(
                            "```baguette\n(field) {parent_name}.{}: {}\n```",
                            f.name,
                            format_type(&f.ty)
                        );
                        if f.ptr.is_wrapped() {
                            md.push_str(&format!("\n\nSmart pointer: `{}`", f.ptr));
                        }
                        return Some(md);
                    }
                }
            }
            if let Some(ty) = doc.typed.def_types.get(&def_id) {
                Some(format!(
                    "```baguette\n(field) {parent_name}.{}: {}\n```",
                    def.name,
                    format_type(ty)
                ))
            } else {
                Some(format!("```baguette\n(field) {parent_name}.{}\n```", def.name))
            }
        }
        DefKind::Protocol => Some(format!("```baguette\nprotocol {}\n```", def.name)),
        DefKind::TypeAlias => {
            if let Some(ty) = doc.typed.def_types.get(&def_id) {
                Some(format!(
                    "```baguette\ntype {} = {}\n```",
                    def.name,
                    format_type(ty)
                ))
            } else {
                Some(format!("```baguette\ntype {}\n```", def.name))
            }
        }
        DefKind::TypeParam => Some(format!("```baguette\n(type parameter) {}\n```", def.name)),
        DefKind::Const => {
            if let Some(ty) = doc.typed.def_types.get(&def_id) {
                Some(format!(
                    "```baguette\nconst {}: {}\n```",
                    def.name,
                    format_type(ty)
                ))
            } else {
                Some(format!("```baguette\nconst {}\n```", def.name))
            }
        }
        DefKind::Import => Some(format!("```baguette\nimport {}\n```", def.name)),
        DefKind::Builtin => Some(format!("```baguette\n(builtin) {}\n```", def.name)),
    }
}

fn format_bir_fn_sig(f: &BirFn) -> String {
    let mut out = String::new();
    if f.is_pub {
        out.push_str("pub ");
    }
    if f.is_async {
        out.push_str("async ");
    }
    out.push_str("def ");
    out.push_str(&f.name);
    if !f.generics.is_empty() {
        out.push('[');
        out.push_str(&format_generics(&f.generics));
        out.push(']');
    }
    out.push('(');
    for (i, p) in f.params.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        if p.is_self {
            match p.borrow {
                BorrowMode::Owned => out.push_str("self"),
                BorrowMode::SharedRef => out.push_str("&self"),
                BorrowMode::MutRef => out.push_str("&mut self"),
            }
        } else {
            out.push_str(&p.name);
            out.push_str(": ");
            out.push_str(&format_param_type(&p.ty, p.borrow));
        }
    }
    out.push_str(") -> ");
    out.push_str(&format_type(&f.ret_ty));
    if let Some(err) = &f.err_ty {
        out.push_str(" raises ");
        out.push_str(&format_type(err));
    }
    out
}

fn format_typed_fn_sig(sig: &bag_types::FnSig) -> String {
    let mut out = String::new();
    if sig.is_pub {
        out.push_str("pub ");
    }
    if sig.is_async {
        out.push_str("async ");
    }
    out.push_str("def ");
    out.push_str(&sig.name);
    if !sig.generics.is_empty() {
        out.push('[');
        out.push_str(&format_generics(&sig.generics));
        out.push(']');
    }
    out.push('(');
    let mut first = true;
    if sig.self_param.is_some() {
        out.push_str("self");
        first = false;
    }
    for (_, name, ty) in &sig.params {
        if !first {
            out.push_str(", ");
        }
        first = false;
        out.push_str(name);
        out.push_str(": ");
        out.push_str(&format_type(ty));
    }
    out.push_str(") -> ");
    out.push_str(&format_type(&sig.ret_ty));
    if let Some(err) = &sig.err_ty {
        out.push_str(" raises ");
        out.push_str(&format_type(err));
    }
    out
}

fn format_fn_borrow_notes(f: &BirFn) -> String {
    let parts: Vec<String> = f
        .params
        .iter()
        .map(|p| {
            let mode = borrow_mode_description(p.borrow);
            format!("`{}`: {mode}", p.name)
        })
        .collect();
    if parts.is_empty() {
        String::new()
    } else {
        format!("Ownership: {}", parts.join(", "))
    }
}

fn borrow_mode_description(mode: BorrowMode) -> &'static str {
    match mode {
        BorrowMode::Owned => "owned",
        BorrowMode::SharedRef => "& (shared borrow)",
        BorrowMode::MutRef => "&mut (mutable borrow)",
    }
}

fn format_param_type(ty: &BirType, borrow: BorrowMode) -> String {
    match ty {
        BirType::Ref { .. } => format_type(ty),
        _ => format!("{}{}", borrow.as_prefix(), format_type(ty)),
    }
}

fn format_local_type(ty: &BirType, ptr: SmartPtrKind) -> String {
    if ptr.is_wrapped() && !matches!(ty, BirType::SmartPtr { .. }) {
        format_type(&BirType::smart_ptr(ptr, ty.clone()))
    } else {
        format_type(ty)
    }
}

fn smart_ptr_in_type(ty: &BirType) -> Option<SmartPtrKind> {
    match ty {
        BirType::SmartPtr { kind, .. } if kind.is_wrapped() => Some(*kind),
        BirType::Option(inner) => smart_ptr_in_type(inner),
        BirType::Ref { inner, .. } => smart_ptr_in_type(inner),
        _ => None,
    }
}

// ============================================================================
// Inlay Hints (`textDocument/inlayHint`)
// ============================================================================

/// Computes LSP inlay hints (unannotated params, return types, locals, struct fields, consts).
pub fn inlay_hints(doc: &AnalyzedDocument, range: Option<LspRange>) -> Vec<JsonValue> {
    let mut hints = Vec::new();
    for &item_id in &doc.module.items {
        collect_item_inlay_hints(doc, item_id, range, &mut hints);
    }
    hints
}

fn push_hint(
    doc: &AnalyzedDocument,
    offset: u32,
    label: String,
    padding_left: bool,
    padding_right: bool,
    filter: Option<LspRange>,
    hints: &mut Vec<JsonValue>,
) {
    let pos = offset_to_position(&doc.file, offset);
    if let Some(r) = filter {
        if !r.contains_position(pos) {
            return;
        }
    }
    hints.push(JsonValue::object([
        ("position", pos.to_json()),
        ("label", JsonValue::from(label)),
        ("kind", JsonValue::from(INLAY_HINT_TYPE)),
        ("paddingLeft", JsonValue::from(padding_left)),
        ("paddingRight", JsonValue::from(padding_right)),
    ]));
}

fn collect_item_inlay_hints(
    doc: &AnalyzedDocument,
    item_id: ItemId,
    filter: Option<LspRange>,
    hints: &mut Vec<JsonValue>,
) {
    let item = doc.arena.item(item_id);
    match &item.kind {
        ItemKind::Fn(fn_decl) => {
            let def_id = doc
                .resolved
                .item_defs
                .get(&item_id)
                .copied()
                .or_else(|| doc.resolved.decl_defs.get(&fn_decl.span).copied());
            collect_fn_inlay_hints(doc, fn_decl, def_id, filter, hints);
        }
        ItemKind::Struct(s) => {
            for field in &s.fields {
                if field.ty.is_none() {
                    let field_name = doc.arena.resolve(field.name);
                    let field_ty = doc
                        .resolved
                        .decl_defs
                        .get(&field.span)
                        .and_then(|d| doc.typed.def_types.get(d))
                        .cloned();
                    if let Some(ty) = field_ty {
                        let name_span = find_ident_span(doc.file.source(), field.span, field_name);
                        push_hint(
                            doc,
                            name_span.end,
                            format!(": {}", format_type(&ty)),
                            false,
                            false,
                            filter,
                            hints,
                        );
                    }
                }
            }
            for method in &s.methods {
                let def_id = doc.resolved.decl_defs.get(&method.span).copied();
                collect_fn_inlay_hints(doc, method, def_id, filter, hints);
            }
        }
        ItemKind::Enum(e) => {
            for method in &e.methods {
                let def_id = doc.resolved.decl_defs.get(&method.span).copied();
                collect_fn_inlay_hints(doc, method, def_id, filter, hints);
            }
        }
        ItemKind::Impl(imp) => {
            for method in &imp.methods {
                let def_id = doc.resolved.decl_defs.get(&method.span).copied();
                collect_fn_inlay_hints(doc, method, def_id, filter, hints);
            }
        }
        ItemKind::Const(c) if c.ty.is_none() => {
            let cname = doc.arena.resolve(c.name);
            let cty = doc
                .resolved
                .item_defs
                .get(&item_id)
                .and_then(|d| doc.typed.def_types.get(d));
            if let Some(ty) = cty {
                let name_span = find_ident_span(doc.file.source(), c.span, cname);
                push_hint(
                    doc,
                    name_span.end,
                    format!(": {}", format_type(ty)),
                    false,
                    false,
                    filter,
                    hints,
                );
            }
        }
        _ => {}
    }
}

fn collect_fn_inlay_hints(
    doc: &AnalyzedDocument,
    decl: &FnDecl,
    def_id: Option<DefId>,
    filter: Option<LspRange>,
    hints: &mut Vec<JsonValue>,
) {
    let bir_fn = find_bir_fn_by_span(doc, decl.span);
    let fn_sig = def_id.and_then(|d| doc.typed.fn_sigs.get(&d));

    // 1. Unannotated parameters.
    for param in &decl.params {
        if param.ty.is_some() {
            continue;
        }
        let pname = doc.arena.resolve(param.name);
        let hint_label = if let Some(bp) = bir_fn.and_then(|bf| {
            bf.params
                .iter()
                .find(|p| !p.is_self && (p.span == param.span || p.name == pname))
        }) {
            format!(": {}", format_param_type(&bp.ty, bp.borrow))
        } else if let Some((_, _, ty)) = fn_sig.and_then(|s| {
            s.params.iter().find(|(_, n, _)| n == pname)
        }) {
            format!(": {}", format_type(ty))
        } else if let Some(ty) = doc
            .resolved
            .decl_defs
            .get(&param.span)
            .and_then(|d| doc.typed.def_types.get(d))
        {
            format!(": {}", format_type(ty))
        } else {
            continue;
        };

        let name_span = find_ident_span(doc.file.source(), param.span, pname);
        push_hint(doc, name_span.end, hint_label, false, false, filter, hints);
    }

    // 2. Unannotated return type.
    if decl.ret_ty.is_none() {
        let (ret_ty, err_ty) = if let Some(bf) = bir_fn {
            (Some(&bf.ret_ty), bf.err_ty.as_ref())
        } else if let Some(sig) = fn_sig {
            (Some(&sig.ret_ty), sig.err_ty.as_ref())
        } else {
            (None, None)
        };

        if let Some(rty) = ret_ty {
            let show = !matches!(rty, BirType::Unit) || err_ty.is_some();
            if show {
                if let Some(rparen_end) = find_fn_params_rparen_end(doc.file.source(), decl) {
                    let mut label = format!("-> {}", format_type(rty));
                    if let Some(ety) = err_ty {
                        if decl.raises_ty.is_none() {
                            label.push_str(&format!(" raises {}", format_type(ety)));
                        }
                    }
                    push_hint(doc, rparen_end, label, true, false, filter, hints);
                }
            }
        }
    }

    // 3. Unannotated local bindings inside function body.
    if let Some(body) = &decl.body {
        collect_block_inlay_hints(doc, body, bir_fn, filter, hints);
    }
}

fn collect_block_inlay_hints(
    doc: &AnalyzedDocument,
    block: &Block,
    bir_fn: Option<&BirFn>,
    filter: Option<LspRange>,
    hints: &mut Vec<JsonValue>,
) {
    for &stmt_id in &block.stmts {
        collect_stmt_inlay_hints(doc, stmt_id, bir_fn, filter, hints);
    }
    if let Some(tail) = block.tail {
        collect_expr_inlay_hints(doc, tail, bir_fn, filter, hints);
    }
}

fn collect_stmt_inlay_hints(
    doc: &AnalyzedDocument,
    stmt_id: StmtId,
    bir_fn: Option<&BirFn>,
    filter: Option<LspRange>,
    hints: &mut Vec<JsonValue>,
) {
    let stmt = doc.arena.stmt(stmt_id);
    match &stmt.kind {
        StmtKind::Let { pattern, ty, value } => {
            if ty.is_none() {
                collect_pattern_inlay_hints(doc, *pattern, bir_fn, filter, hints);
            }
            collect_expr_inlay_hints(doc, *value, bir_fn, filter, hints);
        }
        StmtKind::Assign { target, ty, value } => {
            if ty.is_none() {
                if let Some(def_id) = doc.resolved.introduces_local(stmt_id) {
                    let target_expr = doc.arena.expr(*target);
                    if let Some(label) = format_local_inlay_label(doc, def_id, target_expr.span, bir_fn)
                    {
                        push_hint(
                            doc,
                            target_expr.span.end,
                            label,
                            false,
                            false,
                            filter,
                            hints,
                        );
                    }
                }
            }
            collect_expr_inlay_hints(doc, *value, bir_fn, filter, hints);
        }
        StmtKind::AugAssign { value, .. }
        | StmtKind::Expr(value)
        | StmtKind::Raise(value) => {
            collect_expr_inlay_hints(doc, *value, bir_fn, filter, hints);
        }
        StmtKind::Return(Some(e)) | StmtKind::Break(Some(e)) => {
            collect_expr_inlay_hints(doc, *e, bir_fn, filter, hints);
        }
        StmtKind::If {
            cond,
            then_block,
            elifs,
            else_block,
        } => {
            collect_expr_inlay_hints(doc, *cond, bir_fn, filter, hints);
            collect_block_inlay_hints(doc, then_block, bir_fn, filter, hints);
            for (c, b) in elifs {
                collect_expr_inlay_hints(doc, *c, bir_fn, filter, hints);
                collect_block_inlay_hints(doc, b, bir_fn, filter, hints);
            }
            if let Some(eb) = else_block {
                collect_block_inlay_hints(doc, eb, bir_fn, filter, hints);
            }
        }
        StmtKind::While { cond, body } => {
            collect_expr_inlay_hints(doc, *cond, bir_fn, filter, hints);
            collect_block_inlay_hints(doc, body, bir_fn, filter, hints);
        }
        StmtKind::For {
            pattern,
            iter,
            body,
        } => {
            collect_pattern_inlay_hints(doc, *pattern, bir_fn, filter, hints);
            collect_expr_inlay_hints(doc, *iter, bir_fn, filter, hints);
            collect_block_inlay_hints(doc, body, bir_fn, filter, hints);
        }
        StmtKind::Match { scrutinee, arms } => {
            collect_expr_inlay_hints(doc, *scrutinee, bir_fn, filter, hints);
            for arm in arms {
                if let Some(g) = arm.guard {
                    collect_expr_inlay_hints(doc, g, bir_fn, filter, hints);
                }
                collect_block_inlay_hints(doc, &arm.body, bir_fn, filter, hints);
            }
        }
        StmtKind::Try {
            body,
            excepts,
            finally,
        } => {
            collect_block_inlay_hints(doc, body, bir_fn, filter, hints);
            for ex in excepts {
                collect_block_inlay_hints(doc, &ex.body, bir_fn, filter, hints);
            }
            if let Some(fin) = finally {
                collect_block_inlay_hints(doc, fin, bir_fn, filter, hints);
            }
        }
        StmtKind::With { items, body } => {
            for item in items {
                collect_expr_inlay_hints(doc, item.expr, bir_fn, filter, hints);
            }
            collect_block_inlay_hints(doc, body, bir_fn, filter, hints);
        }
        StmtKind::Spawn { body } | StmtKind::Unsafe { body } => {
            collect_block_inlay_hints(doc, body, bir_fn, filter, hints);
        }
        StmtKind::Item(nested) => {
            collect_item_inlay_hints(doc, *nested, filter, hints);
        }
        StmtKind::Return(None)
        | StmtKind::Break(None)
        | StmtKind::Continue
        | StmtKind::Pass
        | StmtKind::InlineRust { .. }
        | StmtKind::Error => {}
    }
}

fn collect_expr_inlay_hints(
    doc: &AnalyzedDocument,
    expr_id: ExprId,
    bir_fn: Option<&BirFn>,
    filter: Option<LspRange>,
    hints: &mut Vec<JsonValue>,
) {
    let expr = doc.arena.expr(expr_id);
    match &expr.kind {
        ExprKind::Block(b) | ExprKind::Spawn(b) | ExprKind::Unsafe(b) => {
            collect_block_inlay_hints(doc, b, bir_fn, filter, hints);
        }
        ExprKind::MatchExpr { scrutinee, arms } => {
            collect_expr_inlay_hints(doc, *scrutinee, bir_fn, filter, hints);
            for arm in arms {
                collect_block_inlay_hints(doc, &arm.body, bir_fn, filter, hints);
            }
        }
        _ => {}
    }
}

fn collect_pattern_inlay_hints(
    doc: &AnalyzedDocument,
    pat_id: PatternId,
    bir_fn: Option<&BirFn>,
    filter: Option<LspRange>,
    hints: &mut Vec<JsonValue>,
) {
    let pat = doc.arena.pattern(pat_id);
    match &pat.kind {
        PatternKind::Ident(_) => {
            let def_id = doc.resolved.pattern_resolutions.get(&pat_id).copied();
            let label = if let Some(d) = def_id {
                format_local_inlay_label(doc, d, pat.span, bir_fn)
            } else {
                doc.typed
                    .pattern_types
                    .get(&pat_id)
                    .map(|ty| format!(": {}", format_type(ty)))
            };
            if let Some(lbl) = label {
                push_hint(doc, pat.span.end, lbl, false, false, filter, hints);
            }
        }
        PatternKind::Tuple(elems) => {
            for &sub in elems {
                collect_pattern_inlay_hints(doc, sub, bir_fn, filter, hints);
            }
        }
        _ => {}
    }
}

fn format_local_inlay_label(
    doc: &AnalyzedDocument,
    def_id: DefId,
    binding_span: Span,
    bir_fn: Option<&BirFn>,
) -> Option<String> {
    let def = doc.resolved.def(def_id);
    if let Some(bf) = bir_fn {
        if let Some(local) = bf
            .locals
            .iter()
            .find(|l| l.span == binding_span || l.span == def.span || l.name == def.name)
        {
            let mut_prefix = if local.is_mut { "mut " } else { "" };
            let ty_str = format_local_type(&local.ty, local.ptr);
            return Some(format!(": {mut_prefix}{ty_str}"));
        }
    }
    doc.typed
        .def_types
        .get(&def_id)
        .map(|ty| format!(": {}", format_type(ty)))
}

// ============================================================================
// Go-to-Definition (`textDocument/definition`)
// ============================================================================

/// Resolves the definition [`Location`] for the reference under `pos`.
pub fn goto_definition(doc: &AnalyzedDocument, pos: LspPosition) -> Option<JsonValue> {
    let offset = position_to_offset(&doc.file, pos);
    let def_id = find_definition_target(doc, offset)?;
    let def = doc.resolved.def(def_id);
    if def.span.is_dummy() || def.kind == DefKind::Builtin {
        return None;
    }
    Some(JsonValue::object([
        ("uri", JsonValue::from(doc.uri.as_str())),
        ("range", span_to_range(&doc.file, def.span).to_json()),
    ]))
}

fn find_definition_target(doc: &AnalyzedDocument, offset: u32) -> Option<DefId> {
    // 1. Method or field access when cursor is on `.member`.
    if let Some(hit) = find_field_or_method_at_offset(doc, offset) {
        match hit {
            FieldOrMethodHit::Method { def_id, .. } => return Some(def_id),
            FieldOrMethodHit::Field {
                def_id: Some(d), ..
            } => return Some(d),
            FieldOrMethodHit::Field { def_id: None, .. } => {}
        }
    }

    let mut best: Option<(bool, u32, DefId)> = None;

    // 2. Expression resolutions.
    for (&expr_id, &def_id) in &doc.resolved.expr_resolutions {
        let span = doc.arena.expr(expr_id).span;
        if let Some(strict) = span_match(span, offset) {
            consider_candidate(&mut best, strict, span.len(), def_id);
        }
    }

    // 3. Type resolutions.
    for (&type_id, &def_id) in &doc.resolved.type_resolutions {
        let span = doc.arena.ty(type_id).span;
        if let Some(strict) = span_match(span, offset) {
            consider_candidate(&mut best, strict, span.len(), def_id);
        }
    }

    // 4. Pattern resolutions.
    for (&pat_id, &def_id) in &doc.resolved.pattern_resolutions {
        let span = doc.arena.pattern(pat_id).span;
        if let Some(strict) = span_match(span, offset) {
            consider_candidate(&mut best, strict, span.len(), def_id);
        }
    }

    best.map(|(_, _, d)| d)
}

// ============================================================================
// Document Symbols (`textDocument/documentSymbol`)
// ============================================================================

/// Returns hierarchical LSP `DocumentSymbol` objects for all declarations in `doc`.
pub fn document_symbols(doc: &AnalyzedDocument) -> Vec<JsonValue> {
    let mut symbols = Vec::new();
    for &item_id in &doc.module.items {
        if let Some(sym) = item_to_document_symbol(doc, item_id) {
            symbols.push(sym);
        }
    }
    symbols
}

fn item_to_document_symbol(doc: &AnalyzedDocument, item_id: ItemId) -> Option<JsonValue> {
    let item = doc.arena.item(item_id);
    match &item.kind {
        ItemKind::Fn(f) => Some(fn_to_document_symbol(doc, f, SYMBOL_FUNCTION)),
        ItemKind::Struct(s) => {
            let name = doc.arena.resolve(s.name).to_owned();
            let sel = find_ident_span(doc.file.source(), s.span, &name);
            let mut children = Vec::new();
            for field in &s.fields {
                let fname = doc.arena.resolve(field.name).to_owned();
                let fsel = find_ident_span(doc.file.source(), field.span, &fname);
                let detail = doc
                    .resolved
                    .decl_defs
                    .get(&field.span)
                    .and_then(|d| doc.typed.def_types.get(d))
                    .map(format_type);
                children.push(make_document_symbol(
                    doc,
                    &fname,
                    detail.as_deref(),
                    SYMBOL_FIELD,
                    field.span,
                    fsel,
                    Vec::new(),
                ));
            }
            for method in &s.methods {
                children.push(fn_to_document_symbol(doc, method, SYMBOL_METHOD));
            }
            Some(make_document_symbol(
                doc,
                &name,
                None,
                SYMBOL_STRUCT,
                s.span,
                sel,
                children,
            ))
        }
        ItemKind::Enum(e) => {
            let name = doc.arena.resolve(e.name).to_owned();
            let sel = find_ident_span(doc.file.source(), e.span, &name);
            let mut children = Vec::new();
            for variant in &e.variants {
                let vname = doc.arena.resolve(variant.name).to_owned();
                let vsel = find_ident_span(doc.file.source(), variant.span, &vname);
                children.push(make_document_symbol(
                    doc,
                    &vname,
                    None,
                    SYMBOL_ENUM_MEMBER,
                    variant.span,
                    vsel,
                    Vec::new(),
                ));
            }
            for method in &e.methods {
                children.push(fn_to_document_symbol(doc, method, SYMBOL_METHOD));
            }
            Some(make_document_symbol(
                doc,
                &name,
                None,
                SYMBOL_ENUM,
                e.span,
                sel,
                children,
            ))
        }
        ItemKind::Protocol(p) => {
            let name = doc.arena.resolve(p.name).to_owned();
            let sel = find_ident_span(doc.file.source(), p.span, &name);
            let children: Vec<JsonValue> = p
                .methods
                .iter()
                .map(|m| fn_to_document_symbol(doc, m, SYMBOL_METHOD))
                .collect();
            Some(make_document_symbol(
                doc,
                &name,
                None,
                SYMBOL_INTERFACE,
                p.span,
                sel,
                children,
            ))
        }
        ItemKind::Impl(imp) => {
            let target_name = format_ast_type_brief(doc, imp.target);
            let name = if let Some(proto) = imp.protocol {
                format!("impl {} for {target_name}", format_ast_type_brief(doc, proto))
            } else {
                format!("impl {target_name}")
            };
            let sel = doc.arena.ty(imp.target).span;
            let children: Vec<JsonValue> = imp
                .methods
                .iter()
                .map(|m| fn_to_document_symbol(doc, m, SYMBOL_METHOD))
                .collect();
            Some(make_document_symbol(
                doc,
                &name,
                None,
                SYMBOL_OBJECT,
                imp.span,
                sel,
                children,
            ))
        }
        ItemKind::Const(c) => {
            let name = doc.arena.resolve(c.name).to_owned();
            let sel = find_ident_span(doc.file.source(), c.span, &name);
            let detail = doc
                .resolved
                .item_defs
                .get(&item_id)
                .and_then(|d| doc.typed.def_types.get(d))
                .map(format_type);
            Some(make_document_symbol(
                doc,
                &name,
                detail.as_deref(),
                SYMBOL_CONSTANT,
                c.span,
                sel,
                Vec::new(),
            ))
        }
        ItemKind::TypeAlias(ta) => {
            let name = doc.arena.resolve(ta.name).to_owned();
            let sel = find_ident_span(doc.file.source(), ta.span, &name);
            let detail = doc
                .resolved
                .item_defs
                .get(&item_id)
                .and_then(|d| doc.typed.def_types.get(d))
                .map(format_type);
            Some(make_document_symbol(
                doc,
                &name,
                detail.as_deref(),
                SYMBOL_TYPE_PARAMETER,
                ta.span,
                sel,
                Vec::new(),
            ))
        }
        ItemKind::Import(_) | ItemKind::InlineRust { .. } | ItemKind::Error => None,
    }
}

fn fn_to_document_symbol(doc: &AnalyzedDocument, f: &FnDecl, kind: u32) -> JsonValue {
    let name = doc.arena.resolve(f.name).to_owned();
    let sel = find_ident_span(doc.file.source(), f.span, &name);
    let detail = find_bir_fn_by_span(doc, f.span).map(format_bir_fn_sig);
    make_document_symbol(doc, &name, detail.as_deref(), kind, f.span, sel, Vec::new())
}

fn make_document_symbol(
    doc: &AnalyzedDocument,
    name: &str,
    detail: Option<&str>,
    kind: u32,
    range_span: Span,
    selection_span: Span,
    children: Vec<JsonValue>,
) -> JsonValue {
    let clamped_sel = if selection_span.is_dummy()
        || selection_span.start < range_span.start
        || selection_span.end > range_span.end
    {
        range_span
    } else {
        selection_span
    };

    let mut entries: Vec<(&str, JsonValue)> = vec![
        ("name", JsonValue::from(name)),
        ("kind", JsonValue::from(kind)),
        ("range", span_to_range(&doc.file, range_span).to_json()),
        (
            "selectionRange",
            span_to_range(&doc.file, clamped_sel).to_json(),
        ),
    ];
    if let Some(d) = detail {
        entries.push(("detail", JsonValue::from(d)));
    }
    if !children.is_empty() {
        entries.push(("children", JsonValue::Array(children)));
    }
    JsonValue::object(entries)
}

fn format_ast_type_brief(doc: &AnalyzedDocument, type_id: TypeId) -> String {
    match &doc.arena.ty(type_id).kind {
        TypeKind::Named { path, .. } => path
            .iter()
            .map(|s| doc.arena.resolve(*s))
            .collect::<Vec<_>>()
            .join("."),
        _ => doc
            .file
            .slice(doc.arena.ty(type_id).span)
            .unwrap_or("_")
            .to_owned(),
    }
}

// ============================================================================
// Formatting (`textDocument/formatting`)
// ============================================================================

/// Formats `doc` via `bag_fmt::format_source` and returns a full-document `TextEdit` if changed.
pub fn format_document(doc: &AnalyzedDocument, options: Option<&JsonValue>) -> Vec<JsonValue> {
    let mut opts = FormatOptions::default();
    if let Some(o) = options {
        if let Some(tab_size) = o.get_u32("tabSize") {
            if tab_size > 0 {
                opts.indent_width = tab_size as usize;
            }
        }
        if let Some(insert_spaces) = o.get_bool("insertSpaces") {
            opts.use_tabs = !insert_spaces;
        }
    }

    let out = bag_fmt::format_source(doc.file.source(), doc.file.name(), &opts);
    if out.diagnostics.has_errors() || !out.changed || out.formatted == doc.file.source() {
        return Vec::new();
    }

    vec![JsonValue::object([
        ("range", full_document_range(&doc.file).to_json()),
        ("newText", JsonValue::from(out.formatted)),
    ])]
}

// ============================================================================
// Shared lookup & span helpers
// ============================================================================

enum FieldOrMethodHit {
    Method {
        def_id: DefId,
        span: Span,
    },
    Field {
        struct_name: String,
        field_name: String,
        field_ty: BirType,
        ptr: SmartPtrKind,
        def_id: Option<DefId>,
        span: Span,
    },
}

fn find_field_or_method_at_offset(
    doc: &AnalyzedDocument,
    offset: u32,
) -> Option<FieldOrMethodHit> {
    let mut best: Option<(bool, u32, FieldOrMethodHit)> = None;

    // Method calls: `Call { callee: Field { object, field }, .. }`
    for (&call_id, &method_def) in &doc.typed.method_resolutions {
        let call_expr = doc.arena.expr(call_id);
        if let ExprKind::Call { callee, .. } = &call_expr.kind {
            let callee_expr = doc.arena.expr(*callee);
            if let ExprKind::Field { object, field } = &callee_expr.kind {
                let obj_end = doc.arena.expr(*object).span.end;
                let member_span = Span::new(callee_expr.span.file, obj_end, callee_expr.span.end);
                let name = doc.arena.resolve(*field);
                let ident_span = find_ident_span(doc.file.source(), member_span, name);
                if let Some(strict) = span_match(ident_span, offset) {
                    consider_candidate(
                        &mut best,
                        strict,
                        ident_span.len(),
                        FieldOrMethodHit::Method {
                            def_id: method_def,
                            span: ident_span,
                        },
                    );
                }
            }
        }
    }

    // Field accesses: `Field { object, field }`
    for idx in 0..doc.arena.expr_count() {
        let expr_id = ExprId(idx as u32);
        let expr = doc.arena.expr(expr_id);
        if let ExprKind::Field { object, field } = &expr.kind {
            let obj_end = doc.arena.expr(*object).span.end;
            if obj_end > expr.span.end {
                continue;
            }
            let member_span = Span::new(expr.span.file, obj_end, expr.span.end);
            let field_name = doc.arena.resolve(*field);
            let ident_span = find_ident_span(doc.file.source(), member_span, field_name);
            let Some(strict) = span_match(ident_span, offset) else {
                continue;
            };
            let Some(obj_ty) = doc.typed.expr_types.get(object) else {
                continue;
            };
            let base = peel_bir_type(obj_ty);
            if let BirType::Struct {
                name: struct_name, ..
            } = base
            {
                let struct_info = doc
                    .typed
                    .structs
                    .values()
                    .find(|s| s.name == *struct_name);
                let field_info = struct_info.and_then(|s| {
                    s.fields.iter().find(|f| f.name == field_name)
                });
                let bir_ptr = doc
                    .bir
                    .as_ref()
                    .and_then(|b| b.structs.iter().find(|s| s.name == *struct_name))
                    .and_then(|s| s.fields.iter().find(|f| f.name == field_name))
                    .map(|f| f.ptr)
                    .unwrap_or(SmartPtrKind::None);
                let field_ty = field_info
                    .map(|f| f.ty.clone())
                    .or_else(|| doc.typed.expr_types.get(&expr_id).cloned());
                if let Some(fty) = field_ty {
                    consider_candidate(
                        &mut best,
                        strict,
                        ident_span.len(),
                        FieldOrMethodHit::Field {
                            struct_name: struct_name.clone(),
                            field_name: field_name.to_owned(),
                            field_ty: fty,
                            ptr: bir_ptr,
                            def_id: field_info.map(|f| f.def_id),
                            span: ident_span,
                        },
                    );
                }
            }
        }
    }

    best.map(|(_, _, hit)| hit)
}

fn peel_bir_type(mut ty: &BirType) -> &BirType {
    loop {
        match ty {
            BirType::Ref { inner, .. } | BirType::SmartPtr { inner, .. } => ty = inner,
            _ => return ty,
        }
    }
}

fn find_bir_fn_by_span(doc: &AnalyzedDocument, span: Span) -> Option<&BirFn> {
    doc.bir
        .as_ref()?
        .functions
        .iter()
        .find(|f| f.span == span)
}

fn find_bir_fn_for_def<'a>(doc: &'a AnalyzedDocument, def: &DefInfo) -> Option<&'a BirFn> {
    let bir = doc.bir.as_ref()?;
    bir.functions
        .iter()
        .find(|f| f.span == def.span)
        .or_else(|| bir.functions.iter().find(|f| f.name == def.name))
}

fn find_bir_param_for_def<'a>(
    doc: &'a AnalyzedDocument,
    def: &DefInfo,
) -> Option<(&'a BirParam, Option<&'a BirLocal>)> {
    let bir = doc.bir.as_ref()?;
    let parent_fn = def
        .parent
        .map(|p| doc.resolved.def(p))
        .and_then(|pdef| find_bir_fn_for_def(doc, pdef));
    if let Some(bf) = parent_fn {
        if let Some(param) = bf
            .params
            .iter()
            .find(|p| p.span == def.span || p.name == def.name)
        {
            return Some((param, bf.local(param.local)));
        }
    }
    for bf in &bir.functions {
        if let Some(param) = bf.params.iter().find(|p| p.span == def.span) {
            return Some((param, bf.local(param.local)));
        }
    }
    None
}

fn find_bir_local_for_def<'a>(doc: &'a AnalyzedDocument, def: &DefInfo) -> Option<&'a BirLocal> {
    let bir = doc.bir.as_ref()?;
    let parent_fn = def
        .parent
        .map(|p| doc.resolved.def(p))
        .and_then(|pdef| find_bir_fn_for_def(doc, pdef));
    if let Some(bf) = parent_fn {
        if let Some(local) = bf
            .locals
            .iter()
            .find(|l| l.span == def.span || l.name == def.name)
        {
            return Some(local);
        }
    }
    for bf in &bir.functions {
        if let Some(local) = bf.locals.iter().find(|l| l.span == def.span) {
            return Some(local);
        }
    }
    None
}

fn def_name_span(doc: &AnalyzedDocument, def: &DefInfo) -> Span {
    if def.span.is_dummy() || def.name.is_empty() {
        return def.span;
    }
    find_ident_span(doc.file.source(), def.span, &def.name)
}

/// Checks whether `offset` falls within `span`.
/// Returns `Some(true)` for strict containment (`start <= offset < end`) and `Some(false)` for
/// end-boundary containment (`offset == end`).
fn span_match(span: Span, offset: u32) -> Option<bool> {
    if span.is_dummy() {
        return None;
    }
    if offset >= span.start && offset < span.end {
        Some(true)
    } else if offset == span.end && span.end > span.start {
        Some(false)
    } else {
        None
    }
}

fn consider_candidate<T>(
    best: &mut Option<(bool, u32, T)>,
    strict: bool,
    len: u32,
    candidate: T,
) {
    let replace = match best {
        None => true,
        Some((best_strict, best_len, _)) => {
            (strict && !*best_strict) || (strict == *best_strict && len < *best_len)
        }
    };
    if replace {
        *best = Some((strict, len, candidate));
    }
}

/// Finds the first whole-word occurrence of `name` within `outer` in `source`.
fn find_ident_span(source: &str, outer: Span, name: &str) -> Span {
    if outer.is_dummy() || name.is_empty() {
        return outer;
    }
    let start = outer.start as usize;
    let end = (outer.end as usize).min(source.len());
    let Some(slice) = source.get(start..end) else {
        return outer;
    };
    let mut search_from = 0;
    while let Some(rel) = slice[search_from..].find(name) {
        let abs_rel = search_from + rel;
        let before_ok = abs_rel == 0
            || !slice[..abs_rel]
                .chars()
                .next_back()
                .is_some_and(is_ident_char);
        let after_idx = abs_rel + name.len();
        let after_ok = after_idx == slice.len()
            || !slice[after_idx..]
                .chars()
                .next()
                .is_some_and(is_ident_char);
        if before_ok && after_ok {
            let s = (start + abs_rel) as u32;
            let e = s + name.len() as u32;
            return Span::new(outer.file, s, e);
        }
        search_from = abs_rel + 1;
        while search_from < slice.len() && !slice.is_char_boundary(search_from) {
            search_from += 1;
        }
    }
    outer
}

fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Finds the byte offset immediately after the closing `)` of `decl`'s parameter list.
fn find_fn_params_rparen_end(source: &str, decl: &FnDecl) -> Option<u32> {
    let start = decl.span.start as usize;
    let end = decl
        .body
        .as_ref()
        .map(|b| b.span.start as usize)
        .unwrap_or(decl.span.end as usize)
        .min(source.len());
    let slice = source.get(start..end)?;
    let mut depth: i32 = 0;
    let mut started = false;
    for (i, ch) in slice.char_indices() {
        match ch {
            '(' => {
                depth += 1;
                started = true;
            }
            ')' if started => {
                depth -= 1;
                if depth == 0 {
                    return Some((start + i + 1) as u32);
                }
            }
            _ => {}
        }
    }
    None
}
