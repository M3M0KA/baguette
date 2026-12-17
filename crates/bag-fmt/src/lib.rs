//! Baguette source code formatter (`bag fmt`).

mod formatter;
mod trivia;
mod writer;

use std::borrow::Cow;

use bag_diag::DiagnosticBag;
use bag_span::FileId;
use bag_token::BlockStyle;

use crate::formatter::Formatter;
use crate::trivia::Trivia;

/// Configuration options for formatting Baguette source code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormatOptions {
    /// Target block style (`None` preserves the detected file style).
    pub style: Option<BlockStyle>,
    /// Number of spaces per indentation level when `use_tabs` is `false`.
    pub indent_width: usize,
    /// Use tabs instead of spaces for indentation.
    pub use_tabs: bool,
    /// Emit or preserve `#! style:` pragma at the top of the file.
    pub emit_style_pragma: bool,
}

impl Default for FormatOptions {
    fn default() -> Self {
        Self {
            style: None,
            indent_width: 4,
            use_tabs: false,
            emit_style_pragma: false,
        }
    }
}

/// Output produced by [`format_source`].
#[derive(Clone, Debug)]
pub struct FormatOutput {
    pub formatted: String,
    pub detected_style: BlockStyle,
    pub output_style: BlockStyle,
    pub changed: bool,
    pub diagnostics: DiagnosticBag,
}

/// Formats a Baguette source file according to `opts`.
pub fn format_source(source: &str, filename: &str, opts: &FormatOptions) -> FormatOutput {
    let _ = filename;
    let file = FileId(0);
    let mut diags = DiagnosticBag::new();

    // Normalize Windows CRLF (`\r\n`) and lone CR (`\r`) to LF (`\n`) before lexing/parsing
    // so token spans and comment trivia byte offsets are always consistent without spurious diffs.
    let normalized: Cow<'_, str> = if source.contains('\r') {
        Cow::Owned(source.replace("\r\n", "\n").replace('\r', "\n"))
    } else {
        Cow::Borrowed(source)
    };
    let src = normalized.as_ref();

    let lex_out = bag_lexer::lex(file, src, &mut diags);
    let detected_style = lex_out.style;
    let output_style = opts.style.unwrap_or(detected_style);

    if diags.has_errors() {
        return FormatOutput {
            formatted: source.to_string(),
            detected_style,
            output_style,
            changed: false,
            diagnostics: diags,
        };
    }

    let parse_out = bag_parser::parse(file, src, &lex_out.tokens, &mut diags);
    if diags.has_errors() {
        return FormatOutput {
            formatted: source.to_string(),
            detected_style,
            output_style,
            changed: false,
            diagnostics: diags,
        };
    }

    let trivia = Trivia::extract(src, &lex_out.tokens);
    let formatter = Formatter::new(
        src,
        &lex_out.tokens,
        &parse_out.arena,
        &trivia,
        detected_style,
        output_style,
        opts.indent_width,
        opts.use_tabs,
        opts.emit_style_pragma,
    );
    let formatted = formatter.format_module(&parse_out.module);
    let changed = formatted != src;

    FormatOutput {
        formatted,
        detected_style,
        output_style,
        changed,
        diagnostics: diags,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bag_ast::*;
    use std::path::{Path, PathBuf};

    fn parse_checked(src: &str) -> (BlockStyle, AstArena, Module) {
        let mut diags = DiagnosticBag::new();
        let lex_out = bag_lexer::lex(FileId(0), src, &mut diags);
        assert!(
            !diags.has_errors(),
            "lex errors in:\n{src}\nerrors: {:?}",
            diags.diagnostics()
        );
        let parse_out = bag_parser::parse(FileId(0), src, &lex_out.tokens, &mut diags);
        assert!(
            !diags.has_errors(),
            "parse errors in:\n{src}\nerrors: {:?}",
            diags.diagnostics()
        );
        (lex_out.style, parse_out.arena, parse_out.module)
    }

    fn assert_ast_eq(a: &AstArena, ma: &Module, b: &AstArena, mb: &Module) {
        assert_eq!(ma.items.len(), mb.items.len(), "item count mismatch");
        for (&ia, &ib) in ma.items.iter().zip(&mb.items) {
            assert_item_eq(a, ia, b, ib);
        }
    }

    fn assert_item_eq(a: &AstArena, ia: ItemId, b: &AstArena, ib: ItemId) {
        match (&a.item(ia).kind, &b.item(ib).kind) {
            (ItemKind::Fn(fa), ItemKind::Fn(fb)) => assert_fn_eq(a, fa, b, fb),
            (ItemKind::Struct(sa), ItemKind::Struct(sb)) => {
                assert_eq!(sa.vis, sb.vis);
                assert_eq!(a.resolve(sa.name), b.resolve(sb.name));
                assert_generics_eq(a, &sa.generics, b, &sb.generics);
                assert_types_eq(a, &sa.protocols, b, &sb.protocols);
                assert_eq!(sa.fields.len(), sb.fields.len());
                for (fa, fb) in sa.fields.iter().zip(&sb.fields) {
                    assert_field_eq(a, fa, b, fb);
                }
                assert_eq!(sa.methods.len(), sb.methods.len());
                for (ma, mb) in sa.methods.iter().zip(&sb.methods) {
                    assert_fn_eq(a, ma, b, mb);
                }
            }
            (ItemKind::Enum(ea), ItemKind::Enum(eb)) => {
                assert_eq!(ea.vis, eb.vis);
                assert_eq!(a.resolve(ea.name), b.resolve(eb.name));
                assert_generics_eq(a, &ea.generics, b, &eb.generics);
                assert_eq!(ea.variants.len(), eb.variants.len());
                for (va, vb) in ea.variants.iter().zip(&eb.variants) {
                    assert_eq!(a.resolve(va.name), b.resolve(vb.name));
                    match (&va.fields, &vb.fields) {
                        (VariantFields::Unit, VariantFields::Unit) => {}
                        (VariantFields::Tuple(fa), VariantFields::Tuple(fb)) => {
                            assert_eq!(fa.len(), fb.len());
                            for (xa, xb) in fa.iter().zip(fb) {
                                assert_eq!(
                                    xa.name.map(|s| a.resolve(s)),
                                    xb.name.map(|s| b.resolve(s))
                                );
                                assert_type_eq(a, xa.ty, b, xb.ty);
                            }
                        }
                        (VariantFields::Struct(fa), VariantFields::Struct(fb)) => {
                            assert_eq!(fa.len(), fb.len());
                            for (xa, xb) in fa.iter().zip(fb) {
                                assert_field_eq(a, xa, b, xb);
                            }
                        }
                        _ => panic!("variant fields mismatch"),
                    }
                }
                assert_eq!(ea.methods.len(), eb.methods.len());
                for (ma, mb) in ea.methods.iter().zip(&eb.methods) {
                    assert_fn_eq(a, ma, b, mb);
                }
            }
            (ItemKind::Protocol(pa), ItemKind::Protocol(pb)) => {
                assert_eq!(pa.vis, pb.vis);
                assert_eq!(a.resolve(pa.name), b.resolve(pb.name));
                assert_generics_eq(a, &pa.generics, b, &pb.generics);
                assert_types_eq(a, &pa.super_protocols, b, &pb.super_protocols);
                assert_eq!(pa.methods.len(), pb.methods.len());
                for (ma, mb) in pa.methods.iter().zip(&pb.methods) {
                    assert_fn_eq(a, ma, b, mb);
                }
            }
            (ItemKind::Impl(ia), ItemKind::Impl(ib)) => {
                assert_generics_eq(a, &ia.generics, b, &ib.generics);
                assert_eq!(ia.protocol.is_some(), ib.protocol.is_some());
                if let (Some(pa), Some(pb)) = (ia.protocol, ib.protocol) {
                    assert_type_eq(a, pa, b, pb);
                }
                assert_type_eq(a, ia.target, b, ib.target);
                assert_eq!(ia.methods.len(), ib.methods.len());
                for (ma, mb) in ia.methods.iter().zip(&ib.methods) {
                    assert_fn_eq(a, ma, b, mb);
                }
            }
            (ItemKind::TypeAlias(ta), ItemKind::TypeAlias(tb)) => {
                assert_eq!(ta.vis, tb.vis);
                assert_eq!(a.resolve(ta.name), b.resolve(tb.name));
                assert_generics_eq(a, &ta.generics, b, &tb.generics);
                assert_type_eq(a, ta.ty, b, tb.ty);
            }
            (ItemKind::Const(ca), ItemKind::Const(cb)) => {
                assert_eq!(ca.vis, cb.vis);
                assert_eq!(a.resolve(ca.name), b.resolve(cb.name));
                assert_opt_type_eq(a, ca.ty, b, cb.ty);
                assert_expr_eq(a, ca.value, b, cb.value);
            }
            (ItemKind::Import(ia), ItemKind::Import(ib)) => match (&ia.kind, &ib.kind) {
                (
                    ImportKind::Module {
                        path: pa,
                        alias: aa,
                    },
                    ImportKind::Module {
                        path: pb,
                        alias: ab,
                    },
                ) => {
                    assert_syms_eq(a, pa, b, pb);
                    assert_eq!(aa.map(|s| a.resolve(s)), ab.map(|s| b.resolve(s)));
                }
                (
                    ImportKind::From {
                        path: pa,
                        items: ita,
                        wildcard: wa,
                    },
                    ImportKind::From {
                        path: pb,
                        items: itb,
                        wildcard: wb,
                    },
                ) => {
                    assert_syms_eq(a, pa, b, pb);
                    assert_eq!(wa, wb);
                    assert_eq!(ita.len(), itb.len());
                    for (xa, xb) in ita.iter().zip(itb) {
                        assert_eq!(a.resolve(xa.name), b.resolve(xb.name));
                        assert_eq!(
                            xa.alias.map(|s| a.resolve(s)),
                            xb.alias.map(|s| b.resolve(s))
                        );
                    }
                }
                _ => panic!("import kind mismatch"),
            },
            (ItemKind::InlineRust { code: ca }, ItemKind::InlineRust { code: cb }) => {
                assert_eq!(
                    a.resolve(*ca).replace("\r\n", "\n"),
                    b.resolve(*cb).replace("\r\n", "\n")
                );
            }
            (ka, kb) => panic!("item kind mismatch: {ka:?} vs {kb:?}"),
        }
    }

    fn assert_syms_eq(a: &AstArena, sa: &[Symbol], b: &AstArena, sb: &[Symbol]) {
        assert_eq!(sa.len(), sb.len());
        for (&xa, &xb) in sa.iter().zip(sb) {
            assert_eq!(a.resolve(xa), b.resolve(xb));
        }
    }

    fn assert_generics_eq(a: &AstArena, ga: &[GenericParam], b: &AstArena, gb: &[GenericParam]) {
        assert_eq!(ga.len(), gb.len());
        for (xa, xb) in ga.iter().zip(gb) {
            assert_eq!(a.resolve(xa.name), b.resolve(xb.name));
            assert_types_eq(a, &xa.bounds, b, &xb.bounds);
        }
    }

    fn assert_field_eq(a: &AstArena, fa: &FieldDecl, b: &AstArena, fb: &FieldDecl) {
        assert_eq!(fa.vis, fb.vis);
        assert_eq!(a.resolve(fa.name), b.resolve(fb.name));
        assert_opt_type_eq(a, fa.ty, b, fb.ty);
        assert_opt_expr_eq(a, fa.default, b, fb.default);
    }

    fn assert_fn_eq(a: &AstArena, fa: &FnDecl, b: &AstArena, fb: &FnDecl) {
        assert_eq!(fa.vis, fb.vis);
        assert_eq!(fa.is_async, fb.is_async);
        assert_eq!(a.resolve(fa.name), b.resolve(fb.name));
        assert_generics_eq(a, &fa.generics, b, &fb.generics);
        assert_eq!(fa.self_param.is_some(), fb.self_param.is_some());
        assert_eq!(fa.params.len(), fb.params.len());
        for (pa, pb) in fa.params.iter().zip(&fb.params) {
            assert_eq!(a.resolve(pa.name), b.resolve(pb.name));
            assert_opt_type_eq(a, pa.ty, b, pb.ty);
            assert_opt_expr_eq(a, pa.default, b, pb.default);
        }
        assert_opt_type_eq(a, fa.ret_ty, b, fb.ret_ty);
        assert_opt_type_eq(a, fa.raises_ty, b, fb.raises_ty);
        match (&fa.body, &fb.body) {
            (Some(ba), Some(bb)) => assert_block_eq(a, ba, b, bb),
            (None, None) => {}
            _ => panic!("fn body presence mismatch"),
        }
    }

    fn assert_block_eq(a: &AstArena, ba: &Block, b: &AstArena, bb: &Block) {
        assert_eq!(ba.stmts.len(), bb.stmts.len(), "block stmt len mismatch");
        for (&sa, &sb) in ba.stmts.iter().zip(&bb.stmts) {
            assert_stmt_eq(a, sa, b, sb);
        }
        assert_opt_expr_eq(a, ba.tail, b, bb.tail);
    }

    fn assert_stmt_eq(a: &AstArena, sa: StmtId, b: &AstArena, sb: StmtId) {
        match (&a.stmt(sa).kind, &b.stmt(sb).kind) {
            (
                StmtKind::Let {
                    pattern: pa,
                    ty: ta,
                    value: va,
                },
                StmtKind::Let {
                    pattern: pb,
                    ty: tb,
                    value: vb,
                },
            ) => {
                assert_pat_eq(a, *pa, b, *pb);
                assert_opt_type_eq(a, *ta, b, *tb);
                assert_expr_eq(a, *va, b, *vb);
            }
            (
                StmtKind::Assign {
                    target: ta,
                    ty: tya,
                    value: va,
                },
                StmtKind::Assign {
                    target: tb,
                    ty: tyb,
                    value: vb,
                },
            ) => {
                assert_expr_eq(a, *ta, b, *tb);
                assert_opt_type_eq(a, *tya, b, *tyb);
                assert_expr_eq(a, *va, b, *vb);
            }
            (
                StmtKind::AugAssign {
                    target: ta,
                    op: oa,
                    value: va,
                },
                StmtKind::AugAssign {
                    target: tb,
                    op: ob,
                    value: vb,
                },
            ) => {
                assert_expr_eq(a, *ta, b, *tb);
                assert_eq!(oa, ob);
                assert_expr_eq(a, *va, b, *vb);
            }
            (StmtKind::Expr(ea), StmtKind::Expr(eb)) => assert_expr_eq(a, *ea, b, *eb),
            (StmtKind::Return(ea), StmtKind::Return(eb)) => assert_opt_expr_eq(a, *ea, b, *eb),
            (StmtKind::Raise(ea), StmtKind::Raise(eb)) => assert_expr_eq(a, *ea, b, *eb),
            (StmtKind::Break(ea), StmtKind::Break(eb)) => assert_opt_expr_eq(a, *ea, b, *eb),
            (StmtKind::Continue, StmtKind::Continue) | (StmtKind::Pass, StmtKind::Pass) => {}
            (
                StmtKind::If {
                    cond: ca,
                    then_block: ta,
                    elifs: efa,
                    else_block: ela,
                },
                StmtKind::If {
                    cond: cb,
                    then_block: tb,
                    elifs: efb,
                    else_block: elb,
                },
            ) => {
                assert_expr_eq(a, *ca, b, *cb);
                assert_block_eq(a, ta, b, tb);
                assert_eq!(efa.len(), efb.len());
                for ((ca, ba), (cb, bb)) in efa.iter().zip(efb) {
                    assert_expr_eq(a, *ca, b, *cb);
                    assert_block_eq(a, ba, b, bb);
                }
                match (ela, elb) {
                    (Some(ba), Some(bb)) => assert_block_eq(a, ba, b, bb),
                    (None, None) => {}
                    _ => panic!("else mismatch"),
                }
            }
            (StmtKind::While { cond: ca, body: ba }, StmtKind::While { cond: cb, body: bb }) => {
                assert_expr_eq(a, *ca, b, *cb);
                assert_block_eq(a, ba, b, bb);
            }
            (
                StmtKind::For {
                    pattern: pa,
                    iter: ia,
                    body: ba,
                },
                StmtKind::For {
                    pattern: pb,
                    iter: ib,
                    body: bb,
                },
            ) => {
                assert_pat_eq(a, *pa, b, *pb);
                assert_expr_eq(a, *ia, b, *ib);
                assert_block_eq(a, ba, b, bb);
            }
            (
                StmtKind::Match {
                    scrutinee: sa,
                    arms: aa,
                },
                StmtKind::Match {
                    scrutinee: sb,
                    arms: ab,
                },
            ) => {
                assert_expr_eq(a, *sa, b, *sb);
                assert_eq!(aa.len(), ab.len());
                for (xa, xb) in aa.iter().zip(ab) {
                    assert_pat_eq(a, xa.pattern, b, xb.pattern);
                    assert_opt_expr_eq(a, xa.guard, b, xb.guard);
                    assert_block_eq(a, &xa.body, b, &xb.body);
                }
            }
            (
                StmtKind::Try {
                    body: ba,
                    excepts: ea,
                    finally: fa,
                },
                StmtKind::Try {
                    body: bb,
                    excepts: eb,
                    finally: fb,
                },
            ) => {
                assert_block_eq(a, ba, b, bb);
                assert_eq!(ea.len(), eb.len());
                for (xa, xb) in ea.iter().zip(eb) {
                    assert_opt_type_eq(a, xa.ty, b, xb.ty);
                    assert_eq!(
                        xa.binding.map(|s| a.resolve(s)),
                        xb.binding.map(|s| b.resolve(s))
                    );
                    assert_block_eq(a, &xa.body, b, &xb.body);
                }
                match (fa, fb) {
                    (Some(xa), Some(xb)) => assert_block_eq(a, xa, b, xb),
                    (None, None) => {}
                    _ => panic!("finally mismatch"),
                }
            }
            (
                StmtKind::With {
                    items: ia,
                    body: ba,
                },
                StmtKind::With {
                    items: ib,
                    body: bb,
                },
            ) => {
                assert_eq!(ia.len(), ib.len());
                for (xa, xb) in ia.iter().zip(ib) {
                    assert_expr_eq(a, xa.expr, b, xb.expr);
                    assert_eq!(
                        xa.binding.map(|s| a.resolve(s)),
                        xb.binding.map(|s| b.resolve(s))
                    );
                }
                assert_block_eq(a, ba, b, bb);
            }
            (StmtKind::Spawn { body: ba }, StmtKind::Spawn { body: bb })
            | (StmtKind::Unsafe { body: ba }, StmtKind::Unsafe { body: bb }) => {
                assert_block_eq(a, ba, b, bb);
            }
            (StmtKind::InlineRust { code: ca }, StmtKind::InlineRust { code: cb }) => {
                assert_eq!(
                    a.resolve(*ca).replace("\r\n", "\n"),
                    b.resolve(*cb).replace("\r\n", "\n")
                );
            }
            (StmtKind::Item(ia), StmtKind::Item(ib)) => assert_item_eq(a, *ia, b, *ib),
            (ka, kb) => panic!("stmt mismatch: {ka:?} vs {kb:?}"),
        }
    }

    fn assert_opt_type_eq(a: &AstArena, ta: Option<TypeId>, b: &AstArena, tb: Option<TypeId>) {
        match (ta, tb) {
            (Some(xa), Some(xb)) => assert_type_eq(a, xa, b, xb),
            (None, None) => {}
            _ => panic!("opt type mismatch"),
        }
    }

    fn assert_types_eq(a: &AstArena, ta: &[TypeId], b: &AstArena, tb: &[TypeId]) {
        assert_eq!(ta.len(), tb.len());
        for (&xa, &xb) in ta.iter().zip(tb) {
            assert_type_eq(a, xa, b, xb);
        }
    }

    fn assert_type_eq(a: &AstArena, ta: TypeId, b: &AstArena, tb: TypeId) {
        match (&a.ty(ta).kind, &b.ty(tb).kind) {
            (TypeKind::Named { path: pa, args: aa }, TypeKind::Named { path: pb, args: ab }) => {
                assert_syms_eq(a, pa, b, pb);
                assert_types_eq(a, aa, b, ab);
            }
            (TypeKind::Optional(xa), TypeKind::Optional(xb))
            | (TypeKind::List(xa), TypeKind::List(xb))
            | (TypeKind::Box(xa), TypeKind::Box(xb))
            | (TypeKind::Shared(xa), TypeKind::Shared(xb)) => assert_type_eq(a, *xa, b, *xb),
            (TypeKind::Dict { key: ka, value: va }, TypeKind::Dict { key: kb, value: vb }) => {
                assert_type_eq(a, *ka, b, *kb);
                assert_type_eq(a, *va, b, *vb);
            }
            (TypeKind::Tuple(ea), TypeKind::Tuple(eb)) => assert_types_eq(a, ea, b, eb),
            (
                TypeKind::Fn {
                    params: pa,
                    ret: ra,
                    raises: ea,
                },
                TypeKind::Fn {
                    params: pb,
                    ret: rb,
                    raises: eb,
                },
            ) => {
                assert_types_eq(a, pa, b, pb);
                assert_opt_type_eq(a, *ra, b, *rb);
                assert_opt_type_eq(a, *ea, b, *eb);
            }
            (TypeKind::Unit, TypeKind::Unit)
            | (TypeKind::SelfType, TypeKind::SelfType)
            | (TypeKind::Infer, TypeKind::Infer) => {}
            (ka, kb) => panic!("type mismatch: {ka:?} vs {kb:?}"),
        }
    }

    fn assert_pat_eq(a: &AstArena, pa: PatternId, b: &AstArena, pb: PatternId) {
        match (&a.pattern(pa).kind, &b.pattern(pb).kind) {
            (PatternKind::Wildcard, PatternKind::Wildcard) => {}
            (PatternKind::Ident(sa), PatternKind::Ident(sb)) => {
                assert_eq!(a.resolve(*sa), b.resolve(*sb));
            }
            (PatternKind::Literal(la), PatternKind::Literal(lb)) => assert_lit_eq(a, *la, b, *lb),
            (PatternKind::Tuple(xa), PatternKind::Tuple(xb))
            | (PatternKind::Or(xa), PatternKind::Or(xb)) => {
                assert_eq!(xa.len(), xb.len());
                for (&ya, &yb) in xa.iter().zip(xb) {
                    assert_pat_eq(a, ya, b, yb);
                }
            }
            (
                PatternKind::Variant {
                    path: pa,
                    fields: fa,
                    has_rest: ra,
                },
                PatternKind::Variant {
                    path: pb,
                    fields: fb,
                    has_rest: rb,
                },
            ) => {
                assert_syms_eq(a, pa, b, pb);
                assert_eq!(ra, rb);
                assert_eq!(fa.len(), fb.len());
                for (xa, xb) in fa.iter().zip(fb) {
                    assert_eq!(xa.name.map(|s| a.resolve(s)), xb.name.map(|s| b.resolve(s)));
                    assert_pat_eq(a, xa.pattern, b, xb.pattern);
                }
            }
            (
                PatternKind::Range {
                    start: sa,
                    end: ea,
                    inclusive: ia,
                },
                PatternKind::Range {
                    start: sb,
                    end: eb,
                    inclusive: ib,
                },
            ) => {
                assert_eq!(ia, ib);
                assert_opt_expr_eq(a, *sa, b, *sb);
                assert_opt_expr_eq(a, *ea, b, *eb);
            }
            (ka, kb) => panic!("pattern mismatch: {ka:?} vs {kb:?}"),
        }
    }

    fn assert_lit_eq(a: &AstArena, la: Literal, b: &AstArena, lb: Literal) {
        match (la, lb) {
            (Literal::Int(sa), Literal::Int(sb))
            | (Literal::Float(sa), Literal::Float(sb))
            | (Literal::Str(sa), Literal::Str(sb)) => {
                assert_eq!(a.resolve(sa), b.resolve(sb));
            }
            (Literal::Char(ca), Literal::Char(cb)) => assert_eq!(ca, cb),
            (Literal::Bool(ba), Literal::Bool(bb)) => assert_eq!(ba, bb),
            (Literal::None, Literal::None) => {}
            _ => panic!("literal mismatch: {la:?} vs {lb:?}"),
        }
    }

    fn assert_opt_expr_eq(a: &AstArena, ea: Option<ExprId>, b: &AstArena, eb: Option<ExprId>) {
        match (ea, eb) {
            (Some(xa), Some(xb)) => assert_expr_eq(a, xa, b, xb),
            (None, None) => {}
            _ => panic!("opt expr mismatch"),
        }
    }

    fn assert_expr_eq(a: &AstArena, ea: ExprId, b: &AstArena, eb: ExprId) {
        match (&a.expr(ea).kind, &b.expr(eb).kind) {
            (ExprKind::Literal(la), ExprKind::Literal(lb)) => assert_lit_eq(a, *la, b, *lb),
            (ExprKind::Ident(sa), ExprKind::Ident(sb)) => {
                assert_eq!(a.resolve(*sa), b.resolve(*sb));
            }
            (ExprKind::SelfExpr, ExprKind::SelfExpr) => {}
            (ExprKind::Path(pa), ExprKind::Path(pb)) => assert_syms_eq(a, pa, b, pb),
            (ExprKind::FString(fa), ExprKind::FString(fb)) => {
                assert_eq!(fa.len(), fb.len());
                for (xa, xb) in fa.iter().zip(fb) {
                    match (xa, xb) {
                        (FStringSegment::Literal(sa), FStringSegment::Literal(sb)) => {
                            assert_eq!(a.resolve(*sa), b.resolve(*sb));
                        }
                        (
                            FStringSegment::Expr {
                                expr: ea,
                                format_spec: fa,
                            },
                            FStringSegment::Expr {
                                expr: eb,
                                format_spec: fb,
                            },
                        ) => {
                            assert_expr_eq(a, *ea, b, *eb);
                            assert_eq!(fa.map(|s| a.resolve(s)), fb.map(|s| b.resolve(s)));
                        }
                        _ => panic!("fstring segment mismatch"),
                    }
                }
            }
            (
                ExprKind::Unary {
                    op: oa,
                    operand: xa,
                },
                ExprKind::Unary {
                    op: ob,
                    operand: xb,
                },
            ) => {
                assert_eq!(oa, ob);
                assert_expr_eq(a, *xa, b, *xb);
            }
            (
                ExprKind::Binary {
                    op: oa,
                    lhs: la,
                    rhs: ra,
                },
                ExprKind::Binary {
                    op: ob,
                    lhs: lb,
                    rhs: rb,
                },
            ) => {
                assert_eq!(oa, ob);
                assert_expr_eq(a, *la, b, *lb);
                assert_expr_eq(a, *ra, b, *rb);
            }
            (
                ExprKind::Call {
                    callee: ca,
                    type_args: ta,
                    args: aa,
                },
                ExprKind::Call {
                    callee: cb,
                    type_args: tb,
                    args: ab,
                },
            ) => {
                assert_expr_eq(a, *ca, b, *cb);
                assert_types_eq(a, ta, b, tb);
                assert_eq!(aa.len(), ab.len());
                for (xa, xb) in aa.iter().zip(ab) {
                    assert_eq!(xa.name.map(|s| a.resolve(s)), xb.name.map(|s| b.resolve(s)));
                    assert_expr_eq(a, xa.value, b, xb.value);
                }
            }
            (
                ExprKind::Field {
                    object: oa,
                    field: fa,
                },
                ExprKind::Field {
                    object: ob,
                    field: fb,
                },
            ) => {
                assert_expr_eq(a, *oa, b, *ob);
                assert_eq!(a.resolve(*fa), b.resolve(*fb));
            }
            (
                ExprKind::Index {
                    object: oa,
                    index: ia,
                },
                ExprKind::Index {
                    object: ob,
                    index: ib,
                },
            ) => {
                assert_expr_eq(a, *oa, b, *ob);
                assert_expr_eq(a, *ia, b, *ib);
            }
            (
                ExprKind::Slice {
                    object: oa,
                    start: sa,
                    end: ea,
                    step: sta,
                },
                ExprKind::Slice {
                    object: ob,
                    start: sb,
                    end: eb,
                    step: stb,
                },
            ) => {
                assert_expr_eq(a, *oa, b, *ob);
                assert_opt_expr_eq(a, *sa, b, *sb);
                assert_opt_expr_eq(a, *ea, b, *eb);
                assert_opt_expr_eq(a, *sta, b, *stb);
            }
            (
                ExprKind::Range {
                    start: sa,
                    end: ea,
                    inclusive: ia,
                },
                ExprKind::Range {
                    start: sb,
                    end: eb,
                    inclusive: ib,
                },
            ) => {
                assert_eq!(ia, ib);
                assert_opt_expr_eq(a, *sa, b, *sb);
                assert_opt_expr_eq(a, *ea, b, *eb);
            }
            (ExprKind::Tuple(xa), ExprKind::Tuple(xb))
            | (ExprKind::List(xa), ExprKind::List(xb)) => {
                assert_eq!(xa.len(), xb.len());
                for (&ya, &yb) in xa.iter().zip(xb) {
                    assert_expr_eq(a, ya, b, yb);
                }
            }
            (ExprKind::Dict(xa), ExprKind::Dict(xb)) => {
                assert_eq!(xa.len(), xb.len());
                for (&(ka, va), &(kb, vb)) in xa.iter().zip(xb) {
                    assert_expr_eq(a, ka, b, kb);
                    assert_expr_eq(a, va, b, vb);
                }
            }
            (
                ExprKind::ListComp {
                    element: ea,
                    clauses: ca,
                },
                ExprKind::ListComp {
                    element: eb,
                    clauses: cb,
                },
            ) => {
                assert_expr_eq(a, *ea, b, *eb);
                assert_comp_eq(a, ca, b, cb);
            }
            (
                ExprKind::DictComp {
                    key: ka,
                    value: va,
                    clauses: ca,
                },
                ExprKind::DictComp {
                    key: kb,
                    value: vb,
                    clauses: cb,
                },
            ) => {
                assert_expr_eq(a, *ka, b, *kb);
                assert_expr_eq(a, *va, b, *vb);
                assert_comp_eq(a, ca, b, cb);
            }
            (
                ExprKind::IfExpr {
                    cond: ca,
                    then_expr: ta,
                    else_expr: ea,
                },
                ExprKind::IfExpr {
                    cond: cb,
                    then_expr: tb,
                    else_expr: eb,
                },
            ) => {
                assert_expr_eq(a, *ca, b, *cb);
                assert_expr_eq(a, *ta, b, *tb);
                assert_expr_eq(a, *ea, b, *eb);
            }
            (ExprKind::TryPropagate(xa), ExprKind::TryPropagate(xb))
            | (ExprKind::Await { expr: xa }, ExprKind::Await { expr: xb }) => {
                assert_expr_eq(a, *xa, b, *xb);
            }
            (ExprKind::Cast { expr: xa, ty: ta }, ExprKind::Cast { expr: xb, ty: tb }) => {
                assert_expr_eq(a, *xa, b, *xb);
                assert_type_eq(a, *ta, b, *tb);
            }
            (ExprKind::Spawn(ba), ExprKind::Spawn(bb))
            | (ExprKind::Unsafe(ba), ExprKind::Unsafe(bb))
            | (ExprKind::Block(ba), ExprKind::Block(bb)) => assert_block_eq(a, ba, b, bb),
            (
                ExprKind::Lambda {
                    params: pa,
                    ret_ty: ra,
                    body: ba,
                },
                ExprKind::Lambda {
                    params: pb,
                    ret_ty: rb,
                    body: bb,
                },
            ) => {
                assert_eq!(pa.len(), pb.len());
                for (xa, xb) in pa.iter().zip(pb) {
                    assert_eq!(a.resolve(xa.name), b.resolve(xb.name));
                    assert_opt_type_eq(a, xa.ty, b, xb.ty);
                    assert_opt_expr_eq(a, xa.default, b, xb.default);
                }
                assert_opt_type_eq(a, *ra, b, *rb);
                assert_expr_eq(a, *ba, b, *bb);
            }
            (ExprKind::InlineRust(ca), ExprKind::InlineRust(cb)) => {
                assert_eq!(
                    a.resolve(*ca).replace("\r\n", "\n"),
                    b.resolve(*cb).replace("\r\n", "\n")
                );
            }
            (ka, kb) => panic!("expr mismatch: {ka:?} vs {kb:?}"),
        }
    }

    fn assert_comp_eq(a: &AstArena, ca: &[CompClause], b: &AstArena, cb: &[CompClause]) {
        assert_eq!(ca.len(), cb.len());
        for (xa, xb) in ca.iter().zip(cb) {
            assert_pat_eq(a, xa.pattern, b, xb.pattern);
            assert_expr_eq(a, xa.iter, b, xb.iter);
            assert_opt_expr_eq(a, xa.cond, b, xb.cond);
        }
    }

    fn assert_idempotent_and_roundtrip(src: &str) {
        let (_, orig_arena, orig_mod) = parse_checked(src);

        for style in [BlockStyle::Indent, BlockStyle::Braces] {
            let opts = FormatOptions {
                style: Some(style),
                ..FormatOptions::default()
            };
            let out1 = format_source(src, "test.bag", &opts);
            assert!(
                !out1.diagnostics.has_errors(),
                "format({style:?}) errors: {:?}",
                out1.diagnostics.diagnostics()
            );
            assert_eq!(out1.output_style, style);

            let (_, arena1, mod1) = parse_checked(&out1.formatted);
            assert_ast_eq(&orig_arena, &orig_mod, &arena1, &mod1);

            let out2 = format_source(&out1.formatted, "test.bag", &opts);
            assert!(!out2.diagnostics.has_errors());
            assert!(
                !out2.changed,
                "not idempotent in {style:?}:\n--- pass 1 ---\n{}\n--- pass 2 ---\n{}",
                out1.formatted, out2.formatted
            );
            assert_eq!(out1.formatted, out2.formatted);
        }

        // Cross-style round-trip: indent -> braces -> indent, and braces -> indent -> braces.
        let indent_opts = FormatOptions {
            style: Some(BlockStyle::Indent),
            ..FormatOptions::default()
        };
        let braces_opts = FormatOptions {
            style: Some(BlockStyle::Braces),
            ..FormatOptions::default()
        };

        let i1 = format_source(src, "test.bag", &indent_opts);
        let b1 = format_source(&i1.formatted, "test.bag", &braces_opts);
        let i2 = format_source(&b1.formatted, "test.bag", &indent_opts);
        assert_eq!(
            i1.formatted, i2.formatted,
            "indent->braces->indent mismatch"
        );

        let b_start = format_source(src, "test.bag", &braces_opts);
        let i_mid = format_source(&b_start.formatted, "test.bag", &indent_opts);
        let b_end = format_source(&i_mid.formatted, "test.bag", &braces_opts);
        assert_eq!(
            b_start.formatted, b_end.formatted,
            "braces->indent->braces mismatch"
        );
    }

    #[test]
    fn default_options_and_stub_format() {
        let opts = FormatOptions::default();
        assert_eq!(opts.style, None);
        assert_eq!(opts.indent_width, 4);
        assert!(!opts.use_tabs);
        assert!(!opts.emit_style_pragma);

        let out = format_source("def main():\n    pass\n", "test.bag", &opts);
        assert!(!out.changed);
        assert!(!out.diagnostics.has_errors());
        assert_eq!(out.formatted, "def main():\n    pass\n");
    }

    #[test]
    fn invalid_syntax_returns_errors_and_original_source() {
        let bad = "def main(:\n    x =\n";
        let out = format_source(bad, "bad.bag", &FormatOptions::default());
        assert!(out.diagnostics.has_errors());
        assert!(!out.changed);
        assert_eq!(out.formatted, bad);

        let mixed = "def main():\n    if true {\n        pass\n    }\n";
        let out_mixed = format_source(mixed, "mixed.bag", &FormatOptions::default());
        assert!(out_mixed.diagnostics.has_errors());
        assert!(!out_mixed.changed);
        assert_eq!(out_mixed.formatted, mixed);
    }

    #[test]
    fn formats_all_v0_constructs_and_roundtrips() {
        let src = r#"//! stdout: ok
import std.io as io
from std.math import min, max as m

const PI: f64 = 3.14159
pub type Handler = (str) -> bool raises IoError

rust: """fn native_helper() -> i32 { 7 }"""

pub protocol Drawable[T: Clone + Display](Eq):
    def draw(self, ctx: T) -> () raises IoError

pub struct Point[T](Drawable):
    pub x: f64 = 0.0
    y = 0.0

    def norm(self) -> f64:
        return self.x ** 2.0 + self.y ** 2.0

pub enum Shape:
    Empty
    Circle(r: f64)
    Rect(w: f64, h: f64)

    def tag(self) -> str:
        return "shape"

impl[T] Drawable for Point[T]:
    def draw(self, ctx: T) -> () raises IoError:
        pass

pub def compute[T: Eq](self, items: [int], flag: bool = true) -> int? raises IoError:
    let (a, b) = (1, 2 as i64)
    let single = (42,)
    let single_t: (int,) = (7,)
    let d: {str: int} = {"k": 1}
    let boxed: box[shared[int]]? = None
    let fn_opt: ((int) -> int)? = None
    let xs = [x * 2 for x in 0..10 if x % 2 == 0]
    let mp = {k: k + 1 for k in 1..=5}
    let slice = xs[1:4:2]
    let msg = f"hi {a:>4} {{esc}} { {1: 2} }"
    let ch = c'\n'
    let raw = r"a\nb"
    let p = 2 ** 3 ** 2
    let neg_pow = (-2) ** 3
    let pow_neg = -2 ** 3
    let cast_sub = (a + 1) as i64
    let res = parse_val[int](msg)?
    let tern = "yes" if a is not None and b not in xs else "no"
    x = 10
    x += 2
    x //= 3
    x **= 2
    if a > 0:
        a += 1
    elif a == 0:
        pass
    else:
        a -= 1
    while a > 0:
        break
    for item in xs:
        continue
    match a:
        0 | 1:
            pass
        2..=5 if a > 2:
            pass
        Shape.Circle(r: rad):
            pass
        Shape.Rect(_, ..):
            pass
        _:
            pass
    try:
        raise (a as IoError)
    except IoError as e:
        pass
    finally:
        pass
    with (a as IoError) as g:
        pass
    let h = spawn:
        a += 1
    unsafe:
        rust: """let _ = native_helper();"""
    return Some(res)
"#;
        assert_idempotent_and_roundtrip(src);
    }

    #[test]
    fn preserves_comments_directives_and_style_pragma() {
        let src = "\
//! stdout: 7
//! lint: L0001

# Top-level comment
def main(): # header comment
    # Indented comment before let
    let x = 3 # Inline comment
    # Comment between if and else
    if x > 0: # then branch
        let xs = [
            # first item
            1, # one
            2, # two
        ]
        # trailing inside then
    # comment outside if, still inside main
    else: # else branch
        pass
    # trailing inside main

# Trailing comment at EOF
";
        assert_idempotent_and_roundtrip(src);

        let braces = format_source(
            src,
            "comments.bag",
            &FormatOptions {
                style: Some(BlockStyle::Braces),
                emit_style_pragma: true,
                ..FormatOptions::default()
            },
        );
        assert!(!braces.diagnostics.has_errors());
        assert!(braces
            .formatted
            .starts_with("#! style: braces\n//! stdout: 7\n//! lint: L0001\n"));
        for expected in [
            "# Top-level comment",
            "# header comment",
            "# Indented comment before let",
            "# Inline comment",
            "# Comment between if and else",
            "# then branch",
            "# first item",
            "# one",
            "# two",
            "# trailing inside then",
            "# comment outside if, still inside main",
            "# else branch",
            "# trailing inside main",
            "# Trailing comment at EOF",
        ] {
            assert!(
                braces.formatted.contains(expected),
                "missing `{expected}` in:\n{}",
                braces.formatted
            );
        }

        // Convert braces with pragma back to indent with emit_style_pragma = false:
        // existing `#! style:` pragma must be updated cleanly to `indent`.
        let back = format_source(
            &braces.formatted,
            "comments.bag",
            &FormatOptions {
                style: Some(BlockStyle::Indent),
                emit_style_pragma: false,
                ..FormatOptions::default()
            },
        );
        assert!(!back.diagnostics.has_errors());
        assert!(back.formatted.starts_with("#! style: indent\n"));
        assert!(!back.formatted.contains("#! style: braces"));
    }

    #[test]
    fn use_tabs_and_custom_indent_width() {
        let src = "def main():\n    if true:\n        pass\n";
        let tab_opts = FormatOptions {
            style: Some(BlockStyle::Indent),
            use_tabs: true,
            ..FormatOptions::default()
        };
        let tabbed = format_source(src, "tabs.bag", &tab_opts);
        assert!(!tabbed.diagnostics.has_errors());
        assert_eq!(tabbed.formatted, "def main():\n\tif true:\n\t\tpass\n");
        let _ = parse_checked(&tabbed.formatted);

        let w2_opts = FormatOptions {
            style: Some(BlockStyle::Braces),
            indent_width: 2,
            ..FormatOptions::default()
        };
        let w2 = format_source(src, "w2.bag", &w2_opts);
        assert!(!w2.diagnostics.has_errors());
        assert_eq!(
            w2.formatted,
            "def main() {\n  if true {\n    pass\n  }\n}\n"
        );
        let _ = parse_checked(&w2.formatted);
    }

    #[test]
    fn empty_blocks_and_structs_convert_cleanly() {
        let braces = "struct Empty {}\n\ndef noop() {}\n";
        let to_indent = format_source(
            braces,
            "empty.bag",
            &FormatOptions {
                style: Some(BlockStyle::Indent),
                ..FormatOptions::default()
            },
        );
        assert!(!to_indent.diagnostics.has_errors());
        assert_eq!(
            to_indent.formatted,
            "struct Empty:\n    pass\n\ndef noop():\n    pass\n"
        );
        let (_, a_orig, m_orig) = parse_checked(braces);
        let (_, a_ind, m_ind) = parse_checked(&to_indent.formatted);
        // `noop` in indent has explicit `pass` stmt; `Empty` parses with 0 fields & 0 methods.
        assert_eq!(m_orig.items.len(), m_ind.items.len());
        assert_item_eq(&a_orig, m_orig.items[0], &a_ind, m_ind.items[0]);
    }

    #[test]
    fn edge_cases_slices_ranges_fstrings_multiline_comments_and_nested_items() {
        let src = r##"def edge():
    let arr = [1, 2, 3, 4]
    let s1 = arr[:]
    let s2 = arr[: :]
    let s3 = arr[1:]
    let s4 = arr[:3]
    let s5 = arr[: :2]
    let r1 = ..10
    let r2 = ..=10
    let r3 = 0..
    let r4 = 0..=
    let uni = "hello \"world\" \n\t\r\0 \\ \u{1f956}"
    let f = f"q=\"hi\" \n {{b}} {arr[1:3]}"
    let tup = (
        # first elem
        1, # one
        2, # two
    )
    let dict = {
        # k1
        "a": 1, # v1
        "b": 2,
    }
    def inner(
        # param a
        a: int, # a comment
        b: int = 0,
    ) -> int:
        return a + b
    let x = inner(
        # arg 1
        1, # first arg
        b=2,
    )
    rust: r#"let s = """triple""";"#
"##;
        assert_idempotent_and_roundtrip(src);

        // Empty / comments-only / default style preservation.
        let empty = format_source("", "empty.bag", &FormatOptions::default());
        assert!(!empty.diagnostics.has_errors());
        assert_eq!(empty.formatted, "");
        assert!(!empty.changed);

        let only_comments = format_source(
            "//! stdout: none\n# just a comment\n",
            "comments_only.bag",
            &FormatOptions::default(),
        );
        assert!(!only_comments.diagnostics.has_errors());
        assert_eq!(
            only_comments.formatted,
            "//! stdout: none\n# just a comment\n"
        );

        // Style auto-detection with `style: None` preserves Braces.
        let braces_src =
            "def f() {\n    if true {\n        pass\n    } else {\n        pass\n    }\n}\n";
        let auto_braces = format_source(braces_src, "auto.bag", &FormatOptions::default());
        assert_eq!(auto_braces.detected_style, BlockStyle::Braces);
        assert_eq!(auto_braces.output_style, BlockStyle::Braces);
        assert!(!auto_braces.changed);
        assert_eq!(auto_braces.formatted, braces_src);
    }

    fn collect_bag_files(dir: &Path, out: &mut Vec<PathBuf>) {
        let mut entries: Vec<_> = std::fs::read_dir(dir)
            .expect("read spec dir")
            .filter_map(|e| e.ok())
            .collect();
        entries.sort_by_key(|e| e.path());
        for entry in entries {
            let p = entry.path();
            if p.is_dir() {
                collect_bag_files(&p, out);
            } else if p.extension().and_then(|e| e.to_str()) == Some("bag") {
                out.push(p);
            }
        }
    }

    #[test]
    fn integration_all_valid_spec_files() {
        let spec_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/spec");
        let mut files = Vec::new();
        collect_bag_files(&spec_dir, &mut files);
        assert!(!files.is_empty(), "expected spec files in {spec_dir:?}");

        let mut tested = 0usize;
        for path in files {
            let source = std::fs::read_to_string(&path).expect("read .bag file");
            let has_expected_error = source
                .lines()
                .any(|line| line.trim_start().starts_with("//! error:"));
            if has_expected_error {
                continue;
            }
            // Skip files whose own lexer/parser test intentionally expects syntax/lex errors.
            let mut probe_diags = DiagnosticBag::new();
            let lex_probe = bag_lexer::lex(FileId(0), &source, &mut probe_diags);
            if probe_diags.has_errors() {
                continue;
            }
            let _ = bag_parser::parse(FileId(0), &source, &lex_probe.tokens, &mut probe_diags);
            if probe_diags.has_errors() {
                continue;
            }

            tested += 1;
            let filename = path.display().to_string();
            let (_, orig_arena, orig_mod) = parse_checked(&source);

            for style in [BlockStyle::Indent, BlockStyle::Braces] {
                let opts = FormatOptions {
                    style: Some(style),
                    ..FormatOptions::default()
                };
                let pass1 = format_source(&source, &filename, &opts);
                assert!(
                    !pass1.diagnostics.has_errors(),
                    "formatting {filename} in {style:?} failed: {:?}",
                    pass1.diagnostics.diagnostics()
                );

                let (_, arena1, mod1) = parse_checked(&pass1.formatted);
                assert_ast_eq(&orig_arena, &orig_mod, &arena1, &mod1);

                let pass2 = format_source(&pass1.formatted, &filename, &opts);
                assert!(
                    !pass2.diagnostics.has_errors(),
                    "re-formatting {filename} in {style:?} failed"
                );
                assert!(
                    !pass2.changed,
                    "formatting {filename} in {style:?} not idempotent:\n--- pass1 ---\n{}\n--- pass2 ---\n{}",
                    pass1.formatted, pass2.formatted
                );
                assert_eq!(pass1.formatted, pass2.formatted);
            }
        }
        assert!(
            tested >= 50,
            "expected >= 50 valid spec files, got {tested}"
        );
    }

    #[test]
    fn formats_m6_m7_async_await_closures_generics_and_imports_roundtrip() {
        let src = "\
import std.async
import rust.serde_json as sj
from std.collections import Set
from std.iter import map, fold

struct Worker:
    id: int

    pub async def fetch(self, n: int) -> int raises IoError:
        v = await compute(self.id + n)
        return v

enum Job:
    Ping
    Run(n: int)

    async def exec(self) -> int:
        return await compute(1)

impl Worker:
    async def run_all(self) -> int:
        a = await self.fetch(1)
        b = 1 + await compute(2)
        c = await (a + b)
        return c

pub async def compute(x: int) -> int:
    return x * 2

async def main():
    s = Set[int].new()
    let _ = s.insert(1)
    let f1 = |x| x + 1
    let f2 = |a: int, b: int| -> int: a + b
    let f3 = || 42
    let f4 = |req| { let y = req + 1; y }
    let f5 = || {}
    let imm = (|x| x + 1)(5)
    let mapped = map([1, 2, 3], |x| x * 2)
    let total = fold(mapped, 0, |acc, x| acc + x)
    let res = await compute(total + imm)
    let _ = (f1, f2, f3, f4, f5, res, sj)
";
        assert_idempotent_and_roundtrip(src);

        // Verify canonical closure spacing (`|x| x + 1`, not `|x|: x + 1`) and `Set[int].new()`.
        let indent = format_source(
            src,
            "m7.bag",
            &FormatOptions {
                style: Some(BlockStyle::Indent),
                ..FormatOptions::default()
            },
        );
        assert!(indent
            .formatted
            .contains("pub async def fetch(self, n: int) -> int raises IoError:"));
        assert!(indent.formatted.contains("async def exec(self) -> int:"));
        assert!(indent.formatted.contains("b = 1 + await compute(2)"));
        assert!(indent.formatted.contains("c = await (a + b)"));
        assert!(indent.formatted.contains("s = Set[int].new()"));
        assert!(indent.formatted.contains("let f1 = |x| x + 1"));
        assert!(indent
            .formatted
            .contains("let f2 = |a: int, b: int| -> int: a + b"));
        assert!(indent.formatted.contains("let f3 = || 42"));
        assert!(indent
            .formatted
            .contains("let f4 = |req| { let y = req + 1; y }"));
        assert!(indent.formatted.contains("let f5 = || {}"));
        assert!(indent.formatted.contains("let imm = (|x| x + 1)(5)"));
        assert!(indent.formatted.contains("import std.async\n"));
        assert!(indent.formatted.contains("import rust.serde_json as sj\n"));
    }

    #[test]
    fn windows_crlf_normalizes_cleanly_without_spurious_diff_or_broken_comments() {
        // Already canonically formatted except for CRLF endings: `changed` must be false
        // (no spurious diff on Windows checkouts) and output is clean LF.
        let clean_crlf =
            "# Top comment\r\ndef main(): # header\r\n    let x = 1 # inline\r\n    return\r\n";
        let out_clean = format_source(clean_crlf, "crlf_clean.bag", &FormatOptions::default());
        assert!(!out_clean.diagnostics.has_errors());
        assert!(
            !out_clean.changed,
            "already-formatted CRLF should not trigger spurious diff"
        );
        assert!(!out_clean.formatted.contains('\r'));
        assert_eq!(
            out_clean.formatted,
            "# Top comment\ndef main(): # header\n    let x = 1 # inline\n    return\n"
        );

        // Unformatted CRLF with comments and async/await: `changed` must be true,
        // comments preserved at right offsets, and second pass idempotent.
        let messy_crlf = "# header\r\nasync def f(a:int,b:int)->int:\r\n    # inside\r\n    x=1+await g(a,b) # trailing\r\n    return x\r\n";
        let out1 = format_source(messy_crlf, "crlf_messy.bag", &FormatOptions::default());
        assert!(!out1.diagnostics.has_errors());
        assert!(out1.changed);
        assert!(!out1.formatted.contains('\r'));
        assert!(out1.formatted.contains("# header\n"));
        assert!(out1.formatted.contains("# inside\n"));
        assert!(out1
            .formatted
            .contains("x = 1 + await g(a, b) # trailing\n"));

        let out2 = format_source(&out1.formatted, "crlf_messy.bag", &FormatOptions::default());
        assert!(!out2.diagnostics.has_errors());
        assert!(!out2.changed);
        assert_eq!(out1.formatted, out2.formatted);
    }

    #[test]
    fn integration_m6_and_m7_bootstrap_specs_idempotent_and_roundtrip() {
        let spec_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/spec");
        let mut files = Vec::new();
        for entry in std::fs::read_dir(&spec_root).expect("read spec root") {
            let entry = entry.expect("dir entry");
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if name_str.starts_with("m6_") || name_str == "m7_bootstrap" {
                collect_bag_files(&path, &mut files);
            }
        }
        assert!(!files.is_empty(), "expected m6_* and m7_bootstrap specs");

        let mut tested = 0usize;
        for path in files {
            let source = std::fs::read_to_string(&path).expect("read .bag file");
            if source
                .lines()
                .any(|line| line.trim_start().starts_with("//! error:"))
            {
                continue;
            }
            let mut probe_diags = DiagnosticBag::new();
            let lex_probe = bag_lexer::lex(FileId(0), &source, &mut probe_diags);
            if probe_diags.has_errors() {
                continue;
            }
            let _ = bag_parser::parse(FileId(0), &source, &lex_probe.tokens, &mut probe_diags);
            if probe_diags.has_errors() {
                continue;
            }
            tested += 1;
            assert_idempotent_and_roundtrip(&source);
        }
        assert!(
            tested >= 10,
            "expected >= 10 valid m6_*/m7_bootstrap specs, got {tested}"
        );
    }
}
