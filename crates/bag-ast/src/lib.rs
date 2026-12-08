//! Arena-allocated, style-agnostic Abstract Syntax Tree (AST) for Baguette v0.

pub mod arena;
pub mod interner;
pub mod nodes;

pub use arena::{AstArena, ExprId, ItemId, PatternId, StmtId, TypeId};
pub use interner::{Interner, Symbol};
pub use nodes::*;

#[cfg(test)]
mod tests {
    use super::*;
    use bag_span::{FileId, Span};

    #[test]
    fn interner_deduplicates_symbols() {
        let mut arena = AstArena::new();
        let a = arena.intern("Point");
        let b = arena.intern("Point");
        let c = arena.intern("Shape");
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_eq!(arena.resolve(a), "Point");
        assert_eq!(arena.resolve(c), "Shape");
        assert_eq!(arena.interner.len(), 2);
    }

    #[test]
    fn build_full_v0_ast_nodes() {
        let mut arena = AstArena::new();
        let f = FileId(0);
        let sp = Span::new(f, 0, 10);

        let f64_sym = arena.intern("f64");
        let t_f64 = arena.alloc_type(TypeExpr {
            kind: TypeKind::Named {
                path: vec![f64_sym],
                args: vec![],
            },
            span: sp,
        });
        let t_opt_f64 = arena.alloc_type(TypeExpr {
            kind: TypeKind::Optional(t_f64),
            span: sp,
        });
        let t_box = arena.alloc_type(TypeExpr {
            kind: TypeKind::Box(t_opt_f64),
            span: sp,
        });
        let t_shared = arena.alloc_type(TypeExpr {
            kind: TypeKind::Shared(t_f64),
            span: sp,
        });
        assert!(matches!(arena.ty(t_box).kind, TypeKind::Box(_)));
        assert!(matches!(arena.ty(t_shared).kind, TypeKind::Shared(_)));

        let name_sym = arena.intern("name");
        let name_expr = arena.alloc_expr(Expr {
            kind: ExprKind::Ident(name_sym),
            span: sp,
        });
        let hi_sym = arena.intern("hi ");
        let fstr = arena.alloc_expr(Expr {
            kind: ExprKind::FString(vec![
                FStringSegment::Literal(hi_sym),
                FStringSegment::Expr {
                    expr: name_expr,
                    format_spec: None,
                },
            ]),
            span: sp,
        });

        let ret_stmt = arena.alloc_stmt(Stmt {
            kind: StmtKind::Return(Some(fstr)),
            span: sp,
        });

        let fn_name = arena.intern("greet");
        let err_name = arena.intern("IoError");
        let err_ty = arena.alloc_type(TypeExpr {
            kind: TypeKind::Named {
                path: vec![err_name],
                args: vec![],
            },
            span: sp,
        });

        let fn_item = arena.alloc_item(Item {
            kind: ItemKind::Fn(FnDecl {
                vis: Visibility::Public,
                is_async: false,
                name: fn_name,
                generics: vec![],
                self_param: None,
                params: vec![Param {
                    name: name_sym,
                    ty: None, // optional annotation
                    default: None,
                    span: sp,
                }],
                ret_ty: None,
                raises_ty: Some(err_ty),
                body: Some(Block {
                    stmts: vec![ret_stmt],
                    tail: None,
                    span: sp,
                }),
                span: sp,
            }),
            span: sp,
        });

        let module = Module {
            file: f,
            items: vec![fn_item],
            span: sp,
        };
        assert_eq!(module.items.len(), 1);
        assert_eq!(arena.item_count(), 1);
        assert_eq!(arena.stmt_count(), 1);
        assert_eq!(arena.expr_count(), 2);
    }
}
