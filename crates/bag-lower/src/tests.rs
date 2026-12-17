//! Comprehensive independent unit tests for `bag-lower`.

use bag_ast::*;
use bag_bir::{
    pretty_print, BirBinOp, BirCallee, BirExprKind, BirFormatPart, BirLit, BirPattern, BirPlace,
    BirStmtKind, BirType, DeriveKind, FnId, SmartPtrKind, StructId,
};
use bag_diag::DiagnosticBag;
use bag_resolve::{DefKind, ResolvedModule};
use bag_span::{FileId, Span};
use bag_types::{EnumTypeInfo, FieldTypeInfo, FnSig, StructTypeInfo, TypedModule, VariantTypeInfo};

use crate::lower;

fn sp(start: u32, end: u32) -> Span {
    Span::new(FileId(0), start, end)
}

#[test]
fn lowers_hello_with_preserved_spans() {
    let mut arena = AstArena::new();
    let mut resolved = ResolvedModule::default();
    let mut typed = TypedModule::default();

    let print_sym = arena.intern("print");
    let print_def = resolved.alloc_def(
        "print",
        Some(print_sym),
        DefKind::Builtin,
        None,
        true,
        Span::dummy(),
    );
    let main_sym = arena.intern("main");
    let msg_sym = arena.intern("hello, baguette!");

    let callee_e = arena.alloc_expr(Expr {
        kind: ExprKind::Ident(print_sym),
        span: sp(20, 25),
    });
    resolved.expr_resolutions.insert(callee_e, print_def);

    let msg_e = arena.alloc_expr(Expr {
        kind: ExprKind::Literal(Literal::Str(msg_sym)),
        span: sp(26, 44),
    });
    typed.expr_types.insert(msg_e, BirType::Str);

    let call_e = arena.alloc_expr(Expr {
        kind: ExprKind::Call {
            callee: callee_e,
            type_args: vec![],
            args: vec![CallArg {
                name: None,
                value: msg_e,
                span: sp(26, 44),
            }],
        },
        span: sp(20, 45),
    });
    typed.expr_types.insert(call_e, BirType::Unit);

    let call_s = arena.alloc_stmt(Stmt {
        kind: StmtKind::Expr(call_e),
        span: sp(20, 45),
    });

    let main_item = arena.alloc_item(Item {
        kind: ItemKind::Fn(FnDecl {
            vis: Visibility::Public,
            is_async: false,
            name: main_sym,
            generics: vec![],
            self_param: None,
            params: vec![],
            ret_ty: None,
            raises_ty: None,
            body: Some(Block {
                stmts: vec![call_s],
                tail: None,
                span: sp(16, 46),
            }),
            span: sp(0, 46),
        }),
        span: sp(0, 46),
    });
    let main_def = resolved.alloc_def("main", Some(main_sym), DefKind::Fn, None, true, sp(0, 46));
    resolved.item_defs.insert(main_item, main_def);
    typed.fn_sigs.insert(
        main_def,
        FnSig {
            def_id: main_def,
            name: "main".into(),
            is_pub: true,
            is_async: false,
            generics: vec![],
            self_param: None,
            params: vec![],
            ret_ty: BirType::Unit,
            err_ty: None,
        },
    );

    let module = Module {
        file: FileId(0),
        items: vec![main_item],
        span: sp(0, 46),
    };

    let mut diags = DiagnosticBag::new();
    let bir = lower("hello", &arena, &module, &resolved, &typed, &mut diags);

    assert!(!diags.has_errors());
    assert_eq!(bir.functions.len(), 1);
    let main_fn = &bir.functions[0];
    assert_eq!(main_fn.name, "main");
    assert!(main_fn.is_pub);
    assert_eq!(main_fn.span, sp(0, 46));
    assert_eq!(main_fn.body.len(), 1);
    assert_eq!(main_fn.body[0].span, sp(20, 45));
    match &main_fn.body[0].kind {
        BirStmtKind::Expr(e) => {
            assert_eq!(e.span, sp(20, 45));
            match &e.kind {
                BirExprKind::Call {
                    callee: BirCallee::Builtin(name),
                    args,
                    ..
                } => {
                    assert_eq!(name, "print");
                    assert_eq!(args.len(), 1);
                    assert_eq!(args[0].span, sp(26, 44));
                    assert_eq!(
                        args[0].kind,
                        BirExprKind::Lit(BirLit::Str("hello, baguette!".into()))
                    );
                }
                other => panic!("expected builtin print call, got {other:?}"),
            }
        }
        other => panic!("expected expr stmt, got {other:?}"),
    }
    let printed = pretty_print(&bir);
    assert!(printed.contains("@builtin::print(\"hello, baguette!\");"));
}

#[test]
fn lowers_recursive_fib() {
    let mut arena = AstArena::new();
    let mut resolved = ResolvedModule::default();
    let mut typed = TypedModule::default();

    let fib_sym = arena.intern("fib");
    let n_sym = arena.intern("n");
    let one_sym = arena.intern("1");
    let two_sym = arena.intern("2");

    let fib_def = resolved.alloc_def("fib", Some(fib_sym), DefKind::Fn, None, true, sp(0, 80));
    let n_def = resolved.alloc_def(
        "n",
        Some(n_sym),
        DefKind::Param,
        Some(fib_def),
        false,
        sp(12, 18),
    );
    resolved.decl_defs.insert(sp(12, 18), n_def);
    typed.def_types.insert(n_def, BirType::I32);

    // n <= 1
    let n_e1 = arena.alloc_expr(Expr {
        kind: ExprKind::Ident(n_sym),
        span: sp(25, 26),
    });
    resolved.expr_resolutions.insert(n_e1, n_def);
    typed.expr_types.insert(n_e1, BirType::I32);
    let one_e1 = arena.alloc_expr(Expr {
        kind: ExprKind::Literal(Literal::Int(one_sym)),
        span: sp(30, 31),
    });
    typed.expr_types.insert(one_e1, BirType::I32);
    let cond = arena.alloc_expr(Expr {
        kind: ExprKind::Binary {
            op: BinaryOp::Le,
            lhs: n_e1,
            rhs: one_e1,
        },
        span: sp(25, 31),
    });
    typed.expr_types.insert(cond, BirType::Bool);

    // return n
    let n_e2 = arena.alloc_expr(Expr {
        kind: ExprKind::Ident(n_sym),
        span: sp(40, 41),
    });
    resolved.expr_resolutions.insert(n_e2, n_def);
    typed.expr_types.insert(n_e2, BirType::I32);
    let ret_base = arena.alloc_stmt(Stmt {
        kind: StmtKind::Return(Some(n_e2)),
        span: sp(33, 41),
    });

    let if_stmt = arena.alloc_stmt(Stmt {
        kind: StmtKind::If {
            cond,
            then_block: Block {
                stmts: vec![ret_base],
                tail: None,
                span: sp(33, 42),
            },
            elifs: vec![],
            else_block: None,
        },
        span: sp(22, 42),
    });

    // fib(n - 1) + fib(n - 2)
    let fib_ref1 = arena.alloc_expr(Expr {
        kind: ExprKind::Ident(fib_sym),
        span: sp(50, 53),
    });
    resolved.expr_resolutions.insert(fib_ref1, fib_def);
    let n_e3 = arena.alloc_expr(Expr {
        kind: ExprKind::Ident(n_sym),
        span: sp(54, 55),
    });
    resolved.expr_resolutions.insert(n_e3, n_def);
    typed.expr_types.insert(n_e3, BirType::I32);
    let one_e2 = arena.alloc_expr(Expr {
        kind: ExprKind::Literal(Literal::Int(one_sym)),
        span: sp(58, 59),
    });
    typed.expr_types.insert(one_e2, BirType::I32);
    let sub1 = arena.alloc_expr(Expr {
        kind: ExprKind::Binary {
            op: BinaryOp::Sub,
            lhs: n_e3,
            rhs: one_e2,
        },
        span: sp(54, 59),
    });
    typed.expr_types.insert(sub1, BirType::I32);
    let call1 = arena.alloc_expr(Expr {
        kind: ExprKind::Call {
            callee: fib_ref1,
            type_args: vec![],
            args: vec![CallArg {
                name: None,
                value: sub1,
                span: sp(54, 59),
            }],
        },
        span: sp(50, 60),
    });
    typed.expr_types.insert(call1, BirType::I32);

    let fib_ref2 = arena.alloc_expr(Expr {
        kind: ExprKind::Ident(fib_sym),
        span: sp(63, 66),
    });
    resolved.expr_resolutions.insert(fib_ref2, fib_def);
    let n_e4 = arena.alloc_expr(Expr {
        kind: ExprKind::Ident(n_sym),
        span: sp(67, 68),
    });
    resolved.expr_resolutions.insert(n_e4, n_def);
    typed.expr_types.insert(n_e4, BirType::I32);
    let two_e = arena.alloc_expr(Expr {
        kind: ExprKind::Literal(Literal::Int(two_sym)),
        span: sp(71, 72),
    });
    typed.expr_types.insert(two_e, BirType::I32);
    let sub2 = arena.alloc_expr(Expr {
        kind: ExprKind::Binary {
            op: BinaryOp::Sub,
            lhs: n_e4,
            rhs: two_e,
        },
        span: sp(67, 72),
    });
    typed.expr_types.insert(sub2, BirType::I32);
    let call2 = arena.alloc_expr(Expr {
        kind: ExprKind::Call {
            callee: fib_ref2,
            type_args: vec![],
            args: vec![CallArg {
                name: None,
                value: sub2,
                span: sp(67, 72),
            }],
        },
        span: sp(63, 73),
    });
    typed.expr_types.insert(call2, BirType::I32);

    let add = arena.alloc_expr(Expr {
        kind: ExprKind::Binary {
            op: BinaryOp::Add,
            lhs: call1,
            rhs: call2,
        },
        span: sp(50, 73),
    });
    typed.expr_types.insert(add, BirType::I32);
    let ret_rec = arena.alloc_stmt(Stmt {
        kind: StmtKind::Return(Some(add)),
        span: sp(43, 73),
    });

    let fib_item = arena.alloc_item(Item {
        kind: ItemKind::Fn(FnDecl {
            vis: Visibility::Public,
            is_async: false,
            name: fib_sym,
            generics: vec![],
            self_param: None,
            params: vec![Param {
                name: n_sym,
                ty: None,
                default: None,
                span: sp(12, 18),
            }],
            ret_ty: None,
            raises_ty: None,
            body: Some(Block {
                stmts: vec![if_stmt, ret_rec],
                tail: None,
                span: sp(20, 80),
            }),
            span: sp(0, 80),
        }),
        span: sp(0, 80),
    });
    resolved.item_defs.insert(fib_item, fib_def);
    typed.fn_sigs.insert(
        fib_def,
        FnSig {
            def_id: fib_def,
            name: "fib".into(),
            is_pub: true,
            is_async: false,
            generics: vec![],
            self_param: None,
            params: vec![(n_def, "n".into(), BirType::I32)],
            ret_ty: BirType::I32,
            err_ty: None,
        },
    );

    let module = Module {
        file: FileId(0),
        items: vec![fib_item],
        span: sp(0, 80),
    };
    let mut diags = DiagnosticBag::new();
    let bir = lower("fib", &arena, &module, &resolved, &typed, &mut diags);

    assert!(!diags.has_errors());
    assert_eq!(bir.functions.len(), 1);
    assert_eq!(bir.functions[0].id, FnId(0));
    let printed = pretty_print(&bir);
    assert!(printed.contains("pub fn fib(_0/n: i32) -> i32"));
    assert!(printed.contains("if (_0 <= 1)"));
    assert!(printed.contains("return (fib((_0 - 1)) + fib((_0 - 2)));"));
}

#[test]
fn lowers_structs_methods_and_auto_derives() {
    let mut arena = AstArena::new();
    let mut resolved = ResolvedModule::default();
    let mut typed = TypedModule::default();

    let point_sym = arena.intern("Point");
    let x_sym = arena.intern("x");
    let y_sym = arena.intern("y");
    let scale_sym = arena.intern("scale");
    let k_sym = arena.intern("k");
    let main_sym = arena.intern("main");
    let p_sym = arena.intern("p");
    let zero_sym = arena.intern("0.0");
    let two_sym = arena.intern("2.0");
    let f64_sym = arena.intern("f64");

    let t_f64 = arena.alloc_type(TypeExpr {
        kind: TypeKind::Named {
            path: vec![f64_sym],
            args: vec![],
        },
        span: sp(10, 13),
    });

    // Simulate TypedModule using a non-zero StructId (e.g. from DefId(7)) to verify ID remapping!
    let point_def = resolved.alloc_def(
        "Point",
        Some(point_sym),
        DefKind::Struct,
        None,
        true,
        sp(0, 100),
    );
    let x_def = resolved.alloc_def(
        "x",
        Some(x_sym),
        DefKind::Field,
        Some(point_def),
        true,
        sp(20, 26),
    );
    let y_def = resolved.alloc_def(
        "y",
        Some(y_sym),
        DefKind::Field,
        Some(point_def),
        true,
        sp(27, 33),
    );
    let scale_def = resolved.alloc_def(
        "scale",
        Some(scale_sym),
        DefKind::Method,
        Some(point_def),
        true,
        sp(40, 90),
    );
    let self_def = resolved.alloc_def(
        "self",
        None,
        DefKind::SelfParam,
        Some(scale_def),
        false,
        sp(50, 54),
    );
    let k_def = resolved.alloc_def(
        "k",
        Some(k_sym),
        DefKind::Param,
        Some(scale_def),
        false,
        sp(56, 62),
    );

    resolved.decl_defs.insert(sp(40, 90), scale_def);
    resolved.decl_defs.insert(sp(50, 54), self_def);
    resolved.decl_defs.insert(sp(56, 62), k_def);

    let unmapped_point_ty = BirType::Struct {
        id: StructId(99),
        name: "Point".into(),
        type_args: vec![],
    };

    typed.structs.insert(
        point_def,
        StructTypeInfo {
            def_id: point_def,
            name: "Point".into(),
            is_pub: true,
            generics: vec![],
            fields: vec![
                FieldTypeInfo {
                    def_id: x_def,
                    name: "x".into(),
                    ty: BirType::F64,
                    is_pub: true,
                },
                FieldTypeInfo {
                    def_id: y_def,
                    name: "y".into(),
                    ty: BirType::F64,
                    is_pub: true,
                },
            ],
            derives: vec![],
            methods: vec![scale_def],
        },
    );
    typed.fn_sigs.insert(
        scale_def,
        FnSig {
            def_id: scale_def,
            name: "scale".into(),
            is_pub: true,
            is_async: false,
            generics: vec![],
            self_param: Some((self_def, unmapped_point_ty.clone())),
            params: vec![(k_def, "k".into(), BirType::F64)],
            ret_ty: BirType::Unit,
            err_ty: None,
        },
    );

    // self.x *= k
    let self_e = arena.alloc_expr(Expr {
        kind: ExprKind::SelfExpr,
        span: sp(65, 69),
    });
    let self_x = arena.alloc_expr(Expr {
        kind: ExprKind::Field {
            object: self_e,
            field: x_sym,
        },
        span: sp(65, 71),
    });
    let k_e = arena.alloc_expr(Expr {
        kind: ExprKind::Ident(k_sym),
        span: sp(75, 76),
    });
    resolved.expr_resolutions.insert(k_e, k_def);
    typed.expr_types.insert(k_e, BirType::F64);
    let aug_stmt = arena.alloc_stmt(Stmt {
        kind: StmtKind::AugAssign {
            target: self_x,
            op: AugAssignOp::Mul,
            value: k_e,
        },
        span: sp(65, 76),
    });

    let default_y = arena.alloc_expr(Expr {
        kind: ExprKind::Literal(Literal::Float(zero_sym)),
        span: sp(30, 33),
    });
    typed.expr_types.insert(default_y, BirType::F64);

    let struct_item = arena.alloc_item(Item {
        kind: ItemKind::Struct(StructDecl {
            vis: Visibility::Public,
            name: point_sym,
            generics: vec![],
            protocols: vec![],
            fields: vec![
                FieldDecl {
                    vis: Visibility::Public,
                    name: x_sym,
                    ty: Some(t_f64),
                    default: None,
                    span: sp(20, 26),
                },
                FieldDecl {
                    vis: Visibility::Public,
                    name: y_sym,
                    ty: Some(t_f64),
                    default: Some(default_y),
                    span: sp(27, 33),
                },
            ],
            methods: vec![FnDecl {
                vis: Visibility::Public,
                is_async: false,
                name: scale_sym,
                generics: vec![],
                self_param: Some(SelfParam { span: sp(50, 54) }),
                params: vec![Param {
                    name: k_sym,
                    ty: Some(t_f64),
                    default: None,
                    span: sp(56, 62),
                }],
                ret_ty: None,
                raises_ty: None,
                body: Some(Block {
                    stmts: vec![aug_stmt],
                    tail: None,
                    span: sp(64, 90),
                }),
                span: sp(40, 90),
            }],
            span: sp(0, 100),
        }),
        span: sp(0, 100),
    });
    resolved.item_defs.insert(struct_item, point_def);

    // def main(): p = Point(x=2.0); p.scale(2.0)
    let main_def = resolved.alloc_def(
        "main",
        Some(main_sym),
        DefKind::Fn,
        None,
        true,
        sp(110, 180),
    );
    let p_def = resolved.alloc_def(
        "p",
        Some(p_sym),
        DefKind::Local,
        Some(main_def),
        false,
        sp(120, 121),
    );
    typed.def_types.insert(p_def, unmapped_point_ty.clone());

    let p_target = arena.alloc_expr(Expr {
        kind: ExprKind::Ident(p_sym),
        span: sp(120, 121),
    });
    let point_callee = arena.alloc_expr(Expr {
        kind: ExprKind::Ident(point_sym),
        span: sp(124, 129),
    });
    resolved.expr_resolutions.insert(point_callee, point_def);
    let two_e1 = arena.alloc_expr(Expr {
        kind: ExprKind::Literal(Literal::Float(two_sym)),
        span: sp(132, 135),
    });
    typed.expr_types.insert(two_e1, BirType::F64);
    let ctor_call = arena.alloc_expr(Expr {
        kind: ExprKind::Call {
            callee: point_callee,
            type_args: vec![],
            args: vec![CallArg {
                name: Some(x_sym),
                value: two_e1,
                span: sp(130, 135),
            }],
        },
        span: sp(124, 136),
    });
    typed
        .expr_types
        .insert(ctor_call, unmapped_point_ty.clone());
    let assign_p = arena.alloc_stmt(Stmt {
        kind: StmtKind::Assign {
            target: p_target,
            ty: None,
            value: ctor_call,
        },
        span: sp(120, 136),
    });
    resolved.local_intro_stmts.insert(assign_p, p_def);

    let p_recv = arena.alloc_expr(Expr {
        kind: ExprKind::Ident(p_sym),
        span: sp(140, 141),
    });
    resolved.expr_resolutions.insert(p_recv, p_def);
    typed.expr_types.insert(p_recv, unmapped_point_ty);
    let p_scale_field = arena.alloc_expr(Expr {
        kind: ExprKind::Field {
            object: p_recv,
            field: scale_sym,
        },
        span: sp(140, 147),
    });
    let two_e2 = arena.alloc_expr(Expr {
        kind: ExprKind::Literal(Literal::Float(two_sym)),
        span: sp(148, 151),
    });
    typed.expr_types.insert(two_e2, BirType::F64);
    let method_call = arena.alloc_expr(Expr {
        kind: ExprKind::Call {
            callee: p_scale_field,
            type_args: vec![],
            args: vec![CallArg {
                name: None,
                value: two_e2,
                span: sp(148, 151),
            }],
        },
        span: sp(140, 152),
    });
    typed.method_resolutions.insert(method_call, scale_def);
    typed.expr_types.insert(method_call, BirType::Unit);
    let method_stmt = arena.alloc_stmt(Stmt {
        kind: StmtKind::Expr(method_call),
        span: sp(140, 152),
    });

    let main_item = arena.alloc_item(Item {
        kind: ItemKind::Fn(FnDecl {
            vis: Visibility::Public,
            is_async: false,
            name: main_sym,
            generics: vec![],
            self_param: None,
            params: vec![],
            ret_ty: None,
            raises_ty: None,
            body: Some(Block {
                stmts: vec![assign_p, method_stmt],
                tail: None,
                span: sp(115, 180),
            }),
            span: sp(110, 180),
        }),
        span: sp(110, 180),
    });
    resolved.item_defs.insert(main_item, main_def);

    let module = Module {
        file: FileId(0),
        items: vec![struct_item, main_item],
        span: sp(0, 180),
    };
    let mut diags = DiagnosticBag::new();
    let bir = lower("geom", &arena, &module, &resolved, &typed, &mut diags);

    assert!(!diags.has_errors());
    assert_eq!(bir.structs.len(), 1);
    let bs = &bir.structs[0];
    assert_eq!(bs.id, StructId(0));
    assert_eq!(bs.methods, vec![FnId(0)]);
    // f64 supports Debug, Clone, PartialEq, Default — MUST NOT derive Eq or Hash!
    assert_eq!(
        bs.derives,
        vec![
            DeriveKind::Debug,
            DeriveKind::Clone,
            DeriveKind::PartialEq,
            DeriveKind::Default,
        ]
    );

    // Check scale method has self param with remapped StructId(0).
    let scale_fn = bir.function(FnId(0)).unwrap();
    assert_eq!(scale_fn.name, "scale");
    assert!(scale_fn.params[0].is_self);
    assert_eq!(
        scale_fn.params[0].ty,
        BirType::Struct {
            id: StructId(0),
            name: "Point".into(),
            type_args: vec![]
        }
    );

    // Check main's Point(x=2.0) filled default y=0.0 and remapped StructId(0).
    let main_fn = bir.function(FnId(1)).unwrap();
    match &main_fn.body[0].kind {
        BirStmtKind::Let { value, .. } => match &value.kind {
            BirExprKind::StructInit {
                struct_id, fields, ..
            } => {
                assert_eq!(*struct_id, StructId(0));
                assert_eq!(fields.len(), 2);
                assert_eq!(fields[0].0, "x");
                assert_eq!(fields[1].0, "y");
                assert_eq!(fields[1].1.kind, BirExprKind::Lit(BirLit::Float(0.0)));
            }
            other => panic!("expected StructInit, got {other:?}"),
        },
        other => panic!("expected Let, got {other:?}"),
    }
    match &main_fn.body[1].kind {
        BirStmtKind::Expr(e) => match &e.kind {
            BirExprKind::Call {
                callee: BirCallee::Method { name, .. },
                ..
            } => {
                assert_eq!(name, "scale");
            }
            other => panic!("expected Method call, got {other:?}"),
        },
        other => panic!("expected Expr stmt, got {other:?}"),
    }
}

#[test]
fn lowers_enums_and_match_without_enum_default_derive() {
    let mut arena = AstArena::new();
    let mut resolved = ResolvedModule::default();
    let mut typed = TypedModule::default();

    let shape_sym = arena.intern("Shape");
    let circle_sym = arena.intern("Circle");
    let empty_sym = arena.intern("Empty");
    let r_sym = arena.intern("r");
    let i32_sym = arena.intern("i32");
    let s_sym = arena.intern("s");
    let rad_sym = arena.intern("rad");
    let zero_sym = arena.intern("0");
    let area_sym = arena.intern("area");

    let t_i32 = arena.alloc_type(TypeExpr {
        kind: TypeKind::Named {
            path: vec![i32_sym],
            args: vec![],
        },
        span: sp(20, 23),
    });

    let shape_def = resolved.alloc_def(
        "Shape",
        Some(shape_sym),
        DefKind::Enum,
        None,
        true,
        sp(0, 60),
    );
    let circle_def = resolved.alloc_def(
        "Circle",
        Some(circle_sym),
        DefKind::Variant,
        Some(shape_def),
        true,
        sp(15, 25),
    );
    let empty_def = resolved.alloc_def(
        "Empty",
        Some(empty_sym),
        DefKind::Variant,
        Some(shape_def),
        true,
        sp(26, 31),
    );
    resolved.decl_defs.insert(sp(15, 25), circle_def);
    resolved.decl_defs.insert(sp(26, 31), empty_def);

    let shape_ty = BirType::Enum {
        id: bag_bir::EnumId(0),
        name: "Shape".into(),
        type_args: vec![],
    };
    typed.enums.insert(
        shape_def,
        EnumTypeInfo {
            def_id: shape_def,
            name: "Shape".into(),
            is_pub: true,
            generics: vec![],
            variants: vec![
                VariantTypeInfo {
                    def_id: circle_def,
                    name: "Circle".into(),
                    fields: vec![("r".into(), BirType::I32)],
                },
                VariantTypeInfo {
                    def_id: empty_def,
                    name: "Empty".into(),
                    fields: vec![],
                },
            ],
            derives: vec![],
            methods: vec![],
        },
    );

    let enum_item = arena.alloc_item(Item {
        kind: ItemKind::Enum(EnumDecl {
            vis: Visibility::Public,
            name: shape_sym,
            generics: vec![],
            variants: vec![
                VariantDecl {
                    name: circle_sym,
                    fields: VariantFields::Tuple(vec![VariantField {
                        name: Some(r_sym),
                        ty: t_i32,
                        span: sp(20, 25),
                    }]),
                    span: sp(15, 25),
                },
                VariantDecl {
                    name: empty_sym,
                    fields: VariantFields::Unit,
                    span: sp(26, 31),
                },
            ],
            methods: vec![],
            span: sp(0, 60),
        }),
        span: sp(0, 60),
    });
    resolved.item_defs.insert(enum_item, shape_def);

    // def area(s: Shape) -> i32: match s { Circle(rad) => return rad, Empty => return 0 }
    let area_def = resolved.alloc_def("area", Some(area_sym), DefKind::Fn, None, true, sp(70, 150));
    let s_def = resolved.alloc_def(
        "s",
        Some(s_sym),
        DefKind::Param,
        Some(area_def),
        false,
        sp(79, 87),
    );
    let rad_def = resolved.alloc_def(
        "rad",
        Some(rad_sym),
        DefKind::Local,
        Some(area_def),
        false,
        sp(105, 108),
    );
    resolved.decl_defs.insert(sp(79, 87), s_def);
    typed.def_types.insert(rad_def, BirType::I32);

    let scrut = arena.alloc_expr(Expr {
        kind: ExprKind::Ident(s_sym),
        span: sp(96, 97),
    });
    resolved.expr_resolutions.insert(scrut, s_def);
    typed.expr_types.insert(scrut, shape_ty.clone());

    let rad_pat = arena.alloc_pattern(Pattern {
        kind: PatternKind::Ident(rad_sym),
        span: sp(105, 108),
    });
    resolved.pattern_resolutions.insert(rad_pat, rad_def);
    let circle_pat = arena.alloc_pattern(Pattern {
        kind: PatternKind::Variant {
            path: vec![shape_sym, circle_sym],
            fields: vec![FieldPattern {
                name: None,
                pattern: rad_pat,
                span: sp(105, 108),
            }],
            has_rest: false,
        },
        span: sp(98, 109),
    });
    resolved.pattern_resolutions.insert(circle_pat, circle_def);

    let rad_e = arena.alloc_expr(Expr {
        kind: ExprKind::Ident(rad_sym),
        span: sp(117, 120),
    });
    resolved.expr_resolutions.insert(rad_e, rad_def);
    typed.expr_types.insert(rad_e, BirType::I32);
    let ret_rad = arena.alloc_stmt(Stmt {
        kind: StmtKind::Return(Some(rad_e)),
        span: sp(110, 120),
    });

    let empty_pat = arena.alloc_pattern(Pattern {
        kind: PatternKind::Ident(empty_sym),
        span: sp(125, 130),
    });
    resolved.pattern_resolutions.insert(empty_pat, empty_def);
    let zero_e = arena.alloc_expr(Expr {
        kind: ExprKind::Literal(Literal::Int(zero_sym)),
        span: sp(138, 139),
    });
    typed.expr_types.insert(zero_e, BirType::I32);
    let ret_zero = arena.alloc_stmt(Stmt {
        kind: StmtKind::Return(Some(zero_e)),
        span: sp(131, 139),
    });

    let match_stmt = arena.alloc_stmt(Stmt {
        kind: StmtKind::Match {
            scrutinee: scrut,
            arms: vec![
                MatchArm {
                    pattern: circle_pat,
                    guard: None,
                    body: Block {
                        stmts: vec![ret_rad],
                        tail: None,
                        span: sp(110, 120),
                    },
                    span: sp(98, 120),
                },
                MatchArm {
                    pattern: empty_pat,
                    guard: None,
                    body: Block {
                        stmts: vec![ret_zero],
                        tail: None,
                        span: sp(131, 139),
                    },
                    span: sp(125, 139),
                },
            ],
        },
        span: sp(90, 145),
    });

    let area_item = arena.alloc_item(Item {
        kind: ItemKind::Fn(FnDecl {
            vis: Visibility::Public,
            is_async: false,
            name: area_sym,
            generics: vec![],
            self_param: None,
            params: vec![Param {
                name: s_sym,
                ty: None,
                default: None,
                span: sp(79, 87),
            }],
            ret_ty: None,
            raises_ty: None,
            body: Some(Block {
                stmts: vec![match_stmt],
                tail: None,
                span: sp(89, 150),
            }),
            span: sp(70, 150),
        }),
        span: sp(70, 150),
    });
    resolved.item_defs.insert(area_item, area_def);
    typed.fn_sigs.insert(
        area_def,
        FnSig {
            def_id: area_def,
            name: "area".into(),
            is_pub: true,
            is_async: false,
            generics: vec![],
            self_param: None,
            params: vec![(s_def, "s".into(), shape_ty)],
            ret_ty: BirType::I32,
            err_ty: None,
        },
    );

    let module = Module {
        file: FileId(0),
        items: vec![enum_item, area_item],
        span: sp(0, 150),
    };
    let mut diags = DiagnosticBag::new();
    let bir = lower("shapes", &arena, &module, &resolved, &typed, &mut diags);

    assert!(!diags.has_errors());
    assert_eq!(bir.enums.len(), 1);
    // All i32 variants -> Debug, Clone, PartialEq, Eq, Hash (NO Default on enums!).
    assert_eq!(
        bir.enums[0].derives,
        vec![
            DeriveKind::Debug,
            DeriveKind::Clone,
            DeriveKind::PartialEq,
            DeriveKind::Eq,
            DeriveKind::Hash,
        ]
    );
    let area_fn = &bir.functions[0];
    match &area_fn.body[0].kind {
        BirStmtKind::Match { arms, .. } => {
            assert_eq!(arms.len(), 2);
            assert!(matches!(
                &arms[0].pattern,
                BirPattern::Variant { enum_name, variant, fields }
                    if enum_name == "Shape" && variant == "Circle" && fields.len() == 1
            ));
            assert!(matches!(
                &arms[1].pattern,
                BirPattern::Variant { enum_name, variant, fields }
                    if enum_name == "Shape" && variant == "Empty" && fields.is_empty()
            ));
        }
        other => panic!("expected Match stmt, got {other:?}"),
    }
}

#[test]
fn lowers_assign_let_vs_reassign_via_introduces_local() {
    let mut arena = AstArena::new();
    let mut resolved = ResolvedModule::default();
    let mut typed = TypedModule::default();

    let f_sym = arena.intern("counter");
    let x_sym = arena.intern("x");
    let one_sym = arena.intern("1");
    let two_sym = arena.intern("2");

    let f_def = resolved.alloc_def("counter", Some(f_sym), DefKind::Fn, None, false, sp(0, 60));
    let x_def = resolved.alloc_def(
        "x",
        Some(x_sym),
        DefKind::Local,
        Some(f_def),
        false,
        sp(15, 16),
    );
    typed.def_types.insert(x_def, BirType::I32);

    // x = 1  (introduces local -> BirStmtKind::Let)
    let x_t1 = arena.alloc_expr(Expr {
        kind: ExprKind::Ident(x_sym),
        span: sp(15, 16),
    });
    let v1 = arena.alloc_expr(Expr {
        kind: ExprKind::Literal(Literal::Int(one_sym)),
        span: sp(19, 20),
    });
    typed.expr_types.insert(v1, BirType::I32);
    let s1 = arena.alloc_stmt(Stmt {
        kind: StmtKind::Assign {
            target: x_t1,
            ty: None,
            value: v1,
        },
        span: sp(15, 20),
    });
    resolved.local_intro_stmts.insert(s1, x_def);

    // x = 2  (reassignment -> BirStmtKind::Assign)
    let x_t2 = arena.alloc_expr(Expr {
        kind: ExprKind::Ident(x_sym),
        span: sp(25, 26),
    });
    resolved.expr_resolutions.insert(x_t2, x_def);
    let v2 = arena.alloc_expr(Expr {
        kind: ExprKind::Literal(Literal::Int(two_sym)),
        span: sp(29, 30),
    });
    typed.expr_types.insert(v2, BirType::I32);
    let s2 = arena.alloc_stmt(Stmt {
        kind: StmtKind::Assign {
            target: x_t2,
            ty: None,
            value: v2,
        },
        span: sp(25, 30),
    });

    // return x
    let x_ret = arena.alloc_expr(Expr {
        kind: ExprKind::Ident(x_sym),
        span: sp(40, 41),
    });
    resolved.expr_resolutions.insert(x_ret, x_def);
    typed.expr_types.insert(x_ret, BirType::I32);
    let s3 = arena.alloc_stmt(Stmt {
        kind: StmtKind::Return(Some(x_ret)),
        span: sp(33, 41),
    });

    let f_item = arena.alloc_item(Item {
        kind: ItemKind::Fn(FnDecl {
            vis: Visibility::Private,
            is_async: false,
            name: f_sym,
            generics: vec![],
            self_param: None,
            params: vec![],
            ret_ty: None,
            raises_ty: None,
            body: Some(Block {
                stmts: vec![s1, s2, s3],
                tail: None,
                span: sp(10, 50),
            }),
            span: sp(0, 60),
        }),
        span: sp(0, 60),
    });
    resolved.item_defs.insert(f_item, f_def);
    typed.fn_sigs.insert(
        f_def,
        FnSig {
            def_id: f_def,
            name: "counter".into(),
            is_pub: false,
            is_async: false,
            generics: vec![],
            self_param: None,
            params: vec![],
            ret_ty: BirType::I32,
            err_ty: None,
        },
    );

    let module = Module {
        file: FileId(0),
        items: vec![f_item],
        span: sp(0, 60),
    };
    let mut diags = DiagnosticBag::new();
    let bir = lower("locals", &arena, &module, &resolved, &typed, &mut diags);

    let func = &bir.functions[0];
    assert_eq!(func.locals.len(), 1);
    assert!(matches!(func.body[0].kind, BirStmtKind::Let { .. }));
    assert!(matches!(
        func.body[1].kind,
        BirStmtKind::Assign { target: BirPlace::Local(l), .. } if l == func.locals[0].id
    ));
}

#[test]
fn lowers_raises_auto_try_and_try_except() {
    let mut arena = AstArena::new();
    let mut resolved = ResolvedModule::default();
    let mut typed = TypedModule::default();

    let err_sym = arena.intern("IoError");
    let read_sym = arena.intern("read");
    let wrap_sym = arena.intern("wrap");
    let run_sym = arena.intern("run");
    let e_sym = arena.intern("e");
    let msg_sym = arena.intern("boom");

    let err_ty = BirType::Opaque("IoError".into());
    let err_ast_ty = arena.alloc_type(TypeExpr {
        kind: TypeKind::Named {
            path: vec![err_sym],
            args: vec![],
        },
        span: sp(5, 12),
    });

    // def read() -> str raises IoError: raise "boom"
    let read_def = resolved.alloc_def("read", Some(read_sym), DefKind::Fn, None, false, sp(0, 40));
    let boom_e = arena.alloc_expr(Expr {
        kind: ExprKind::Literal(Literal::Str(msg_sym)),
        span: sp(25, 31),
    });
    typed.expr_types.insert(boom_e, err_ty.clone());
    let raise_s = arena.alloc_stmt(Stmt {
        kind: StmtKind::Raise(boom_e),
        span: sp(19, 31),
    });
    let read_item = arena.alloc_item(Item {
        kind: ItemKind::Fn(FnDecl {
            vis: Visibility::Private,
            is_async: false,
            name: read_sym,
            generics: vec![],
            self_param: None,
            params: vec![],
            ret_ty: None,
            raises_ty: Some(err_ast_ty),
            body: Some(Block {
                stmts: vec![raise_s],
                tail: None,
                span: sp(15, 40),
            }),
            span: sp(0, 40),
        }),
        span: sp(0, 40),
    });
    resolved.item_defs.insert(read_item, read_def);
    typed.fn_sigs.insert(
        read_def,
        FnSig {
            def_id: read_def,
            name: "read".into(),
            is_pub: false,
            is_async: false,
            generics: vec![],
            self_param: None,
            params: vec![],
            ret_ty: BirType::Str,
            err_ty: Some(err_ty.clone()),
        },
    );

    // def wrap() -> str raises IoError: return read()  [read() in auto_try_exprs]
    let wrap_def = resolved.alloc_def("wrap", Some(wrap_sym), DefKind::Fn, None, false, sp(50, 90));
    let read_ref = arena.alloc_expr(Expr {
        kind: ExprKind::Ident(read_sym),
        span: sp(70, 74),
    });
    resolved.expr_resolutions.insert(read_ref, read_def);
    let read_call = arena.alloc_expr(Expr {
        kind: ExprKind::Call {
            callee: read_ref,
            type_args: vec![],
            args: vec![],
        },
        span: sp(70, 76),
    });
    typed
        .expr_types
        .insert(read_call, BirType::result(BirType::Str, err_ty.clone()));
    typed.auto_try_exprs.insert(read_call);
    let ret_wrap = arena.alloc_stmt(Stmt {
        kind: StmtKind::Return(Some(read_call)),
        span: sp(63, 76),
    });
    let wrap_item = arena.alloc_item(Item {
        kind: ItemKind::Fn(FnDecl {
            vis: Visibility::Private,
            is_async: false,
            name: wrap_sym,
            generics: vec![],
            self_param: None,
            params: vec![],
            ret_ty: None,
            raises_ty: Some(err_ast_ty),
            body: Some(Block {
                stmts: vec![ret_wrap],
                tail: None,
                span: sp(60, 90),
            }),
            span: sp(50, 90),
        }),
        span: sp(50, 90),
    });
    resolved.item_defs.insert(wrap_item, wrap_def);
    typed.fn_sigs.insert(
        wrap_def,
        FnSig {
            def_id: wrap_def,
            name: "wrap".into(),
            is_pub: false,
            is_async: false,
            generics: vec![],
            self_param: None,
            params: vec![],
            ret_ty: BirType::Str,
            err_ty: Some(err_ty.clone()),
        },
    );

    // def run(): try: wrap() except IoError as e: pass
    let run_def = resolved.alloc_def("run", Some(run_sym), DefKind::Fn, None, true, sp(100, 160));
    let e_def = resolved.alloc_def(
        "e",
        Some(e_sym),
        DefKind::Local,
        Some(run_def),
        false,
        sp(130, 145),
    );
    resolved.decl_defs.insert(sp(130, 145), e_def);
    typed.def_types.insert(e_def, err_ty);

    let wrap_ref = arena.alloc_expr(Expr {
        kind: ExprKind::Ident(wrap_sym),
        span: sp(115, 119),
    });
    resolved.expr_resolutions.insert(wrap_ref, wrap_def);
    let wrap_call = arena.alloc_expr(Expr {
        kind: ExprKind::Call {
            callee: wrap_ref,
            type_args: vec![],
            args: vec![],
        },
        span: sp(115, 121),
    });
    typed.auto_try_exprs.insert(wrap_call);
    let try_call_s = arena.alloc_stmt(Stmt {
        kind: StmtKind::Expr(wrap_call),
        span: sp(115, 121),
    });
    let pass_s = arena.alloc_stmt(Stmt {
        kind: StmtKind::Pass,
        span: sp(148, 152),
    });
    let try_stmt = arena.alloc_stmt(Stmt {
        kind: StmtKind::Try {
            body: Block {
                stmts: vec![try_call_s],
                tail: None,
                span: sp(110, 125),
            },
            excepts: vec![ExceptClause {
                ty: Some(err_ast_ty),
                binding: Some(e_sym),
                body: Block {
                    stmts: vec![pass_s],
                    tail: None,
                    span: sp(146, 155),
                },
                span: sp(130, 145),
            }],
            finally: None,
        },
        span: sp(105, 155),
    });

    let run_item = arena.alloc_item(Item {
        kind: ItemKind::Fn(FnDecl {
            vis: Visibility::Public,
            is_async: false,
            name: run_sym,
            generics: vec![],
            self_param: None,
            params: vec![],
            ret_ty: None,
            raises_ty: None,
            body: Some(Block {
                stmts: vec![try_stmt],
                tail: None,
                span: sp(104, 160),
            }),
            span: sp(100, 160),
        }),
        span: sp(100, 160),
    });
    resolved.item_defs.insert(run_item, run_def);

    let module = Module {
        file: FileId(0),
        items: vec![read_item, wrap_item, run_item],
        span: sp(0, 160),
    };
    let mut diags = DiagnosticBag::new();
    let bir = lower("errors", &arena, &module, &resolved, &typed, &mut diags);

    assert!(!diags.has_errors());
    assert!(matches!(
        bir.functions[0].body[0].kind,
        BirStmtKind::Raise(_)
    ));
    match &bir.functions[1].body[0].kind {
        BirStmtKind::Return(Some(e)) => {
            assert!(matches!(e.kind, BirExprKind::TryPropagate(_)));
            assert_eq!(e.ty, BirType::Str);
        }
        other => panic!("expected Return(TryPropagate), got {other:?}"),
    }
    match &bir.functions[2].body[0].kind {
        BirStmtKind::Match { scrutinee, arms } => {
            assert!(matches!(scrutinee.kind, BirExprKind::Block { .. }));
            assert_eq!(arms.len(), 2);
            assert!(matches!(
                &arms[1].pattern,
                BirPattern::Variant { enum_name, variant, .. } if enum_name == "Result" && variant == "Err"
            ));
        }
        other => panic!("expected Match lowering for try/except, got {other:?}"),
    }
}

#[test]
fn lowers_comprehensions_fstrings_consts_and_advanced_stmts() {
    let mut arena = AstArena::new();
    let mut resolved = ResolvedModule::default();
    let mut typed = TypedModule::default();

    let pi_sym = arena.intern("PI");
    let pi_lit = arena.intern("42.25");
    let demo_sym = arena.intern("demo");
    let x_sym = arena.intern("x");
    let xs_sym = arena.intern("xs");
    let zero_sym = arena.intern("0");
    let one_sym = arena.intern("1");
    let two_sym = arena.intern("2");
    let hi_sym = arena.intern("val=");
    let spec_sym = arena.intern(".2f");
    let rust_sym = arena.intern("let _ = 1;");

    // const PI: f64 = 3.14159
    let pi_val = arena.alloc_expr(Expr {
        kind: ExprKind::Literal(Literal::Float(pi_lit)),
        span: sp(14, 21),
    });
    typed.expr_types.insert(pi_val, BirType::F64);
    let const_item = arena.alloc_item(Item {
        kind: ItemKind::Const(ConstDecl {
            vis: Visibility::Public,
            name: pi_sym,
            ty: None,
            value: pi_val,
            span: sp(0, 21),
        }),
        span: sp(0, 21),
    });
    let pi_def = resolved.alloc_def("PI", Some(pi_sym), DefKind::Const, None, true, sp(0, 21));
    resolved.item_defs.insert(const_item, pi_def);
    typed.def_types.insert(pi_def, BirType::F64);

    let demo_def = resolved.alloc_def("demo", Some(demo_sym), DefKind::Fn, None, true, sp(30, 200));
    let x_def = resolved.alloc_def(
        "x",
        Some(x_sym),
        DefKind::Local,
        Some(demo_def),
        false,
        sp(50, 51),
    );
    let xs_def = resolved.alloc_def(
        "xs",
        Some(xs_sym),
        DefKind::Local,
        Some(demo_def),
        false,
        sp(40, 42),
    );
    typed.def_types.insert(x_def, BirType::I32);
    typed.def_types.insert(xs_def, BirType::list(BirType::I32));

    // xs = [x * 2 for x in 0..10 if x > 0]
    let x_pat = arena.alloc_pattern(Pattern {
        kind: PatternKind::Ident(x_sym),
        span: sp(50, 51),
    });
    resolved.pattern_resolutions.insert(x_pat, x_def);
    typed.pattern_types.insert(x_pat, BirType::I32);

    let zero_e = arena.alloc_expr(Expr {
        kind: ExprKind::Literal(Literal::Int(zero_sym)),
        span: sp(55, 56),
    });
    typed.expr_types.insert(zero_e, BirType::I32);
    let one_e = arena.alloc_expr(Expr {
        kind: ExprKind::Literal(Literal::Int(one_sym)),
        span: sp(58, 59),
    });
    typed.expr_types.insert(one_e, BirType::I32);
    let range_e = arena.alloc_expr(Expr {
        kind: ExprKind::Range {
            start: Some(zero_e),
            end: Some(one_e),
            inclusive: false,
        },
        span: sp(55, 59),
    });

    let x_ref1 = arena.alloc_expr(Expr {
        kind: ExprKind::Ident(x_sym),
        span: sp(44, 45),
    });
    resolved.expr_resolutions.insert(x_ref1, x_def);
    typed.expr_types.insert(x_ref1, BirType::I32);
    let two_e = arena.alloc_expr(Expr {
        kind: ExprKind::Literal(Literal::Int(two_sym)),
        span: sp(48, 49),
    });
    typed.expr_types.insert(two_e, BirType::I32);
    let elem_e = arena.alloc_expr(Expr {
        kind: ExprKind::Binary {
            op: BinaryOp::Mul,
            lhs: x_ref1,
            rhs: two_e,
        },
        span: sp(44, 49),
    });
    typed.expr_types.insert(elem_e, BirType::I32);

    let x_ref2 = arena.alloc_expr(Expr {
        kind: ExprKind::Ident(x_sym),
        span: sp(63, 64),
    });
    resolved.expr_resolutions.insert(x_ref2, x_def);
    typed.expr_types.insert(x_ref2, BirType::I32);
    let cond_e = arena.alloc_expr(Expr {
        kind: ExprKind::Binary {
            op: BinaryOp::Gt,
            lhs: x_ref2,
            rhs: zero_e,
        },
        span: sp(63, 68),
    });
    typed.expr_types.insert(cond_e, BirType::Bool);

    let comp_e = arena.alloc_expr(Expr {
        kind: ExprKind::ListComp {
            element: elem_e,
            clauses: vec![CompClause {
                pattern: x_pat,
                iter: range_e,
                cond: Some(cond_e),
                span: sp(49, 68),
            }],
        },
        span: sp(43, 69),
    });
    typed.expr_types.insert(comp_e, BirType::list(BirType::I32));

    let xs_target = arena.alloc_expr(Expr {
        kind: ExprKind::Ident(xs_sym),
        span: sp(40, 42),
    });
    let s_comp = arena.alloc_stmt(Stmt {
        kind: StmtKind::Assign {
            target: xs_target,
            ty: None,
            value: comp_e,
        },
        span: sp(40, 69),
    });
    resolved.local_intro_stmts.insert(s_comp, xs_def);

    // f"val={PI:.2f}"
    let pi_ref = arena.alloc_expr(Expr {
        kind: ExprKind::Ident(pi_sym),
        span: sp(80, 82),
    });
    resolved.expr_resolutions.insert(pi_ref, pi_def);
    typed.expr_types.insert(pi_ref, BirType::F64);
    let fstr_e = arena.alloc_expr(Expr {
        kind: ExprKind::FString(vec![
            FStringSegment::Literal(hi_sym),
            FStringSegment::Expr {
                expr: pi_ref,
                format_spec: Some(spec_sym),
            },
        ]),
        span: sp(74, 89),
    });
    let s_fstr = arena.alloc_stmt(Stmt {
        kind: StmtKind::Expr(fstr_e),
        span: sp(74, 89),
    });

    // spawn: expr(xs)
    let xs_ref = arena.alloc_expr(Expr {
        kind: ExprKind::Ident(xs_sym),
        span: sp(100, 102),
    });
    resolved.expr_resolutions.insert(xs_ref, xs_def);
    let s_use_xs = arena.alloc_stmt(Stmt {
        kind: StmtKind::Expr(xs_ref),
        span: sp(100, 102),
    });
    let s_spawn = arena.alloc_stmt(Stmt {
        kind: StmtKind::Spawn {
            body: Block {
                stmts: vec![s_use_xs],
                tail: None,
                span: sp(95, 105),
            },
        },
        span: sp(92, 105),
    });

    // unsafe: rust: """let _ = 1;"""
    let s_rust = arena.alloc_stmt(Stmt {
        kind: StmtKind::InlineRust { code: rust_sym },
        span: sp(115, 130),
    });
    let s_unsafe = arena.alloc_stmt(Stmt {
        kind: StmtKind::Unsafe {
            body: Block {
                stmts: vec![s_rust],
                tail: None,
                span: sp(112, 132),
            },
        },
        span: sp(108, 132),
    });

    let demo_item = arena.alloc_item(Item {
        kind: ItemKind::Fn(FnDecl {
            vis: Visibility::Public,
            is_async: false,
            name: demo_sym,
            generics: vec![],
            self_param: None,
            params: vec![],
            ret_ty: None,
            raises_ty: None,
            body: Some(Block {
                stmts: vec![s_comp, s_fstr, s_spawn, s_unsafe],
                tail: None,
                span: sp(35, 200),
            }),
            span: sp(30, 200),
        }),
        span: sp(30, 200),
    });
    resolved.item_defs.insert(demo_item, demo_def);

    let module = Module {
        file: FileId(0),
        items: vec![const_item, demo_item],
        span: sp(0, 200),
    };
    let mut diags = DiagnosticBag::new();
    let bir = lower("misc", &arena, &module, &resolved, &typed, &mut diags);

    assert!(!diags.has_errors());
    assert_eq!(bir.consts.len(), 1);
    assert_eq!(bir.consts[0].name, "PI");
    assert_eq!(bir.consts[0].ty, BirType::F64);
    assert_eq!(
        bir.consts[0].value.kind,
        BirExprKind::Lit(BirLit::Float(42.25))
    );

    let f = &bir.functions[0];
    // List comprehension lowered to Block { Let [], For { If { push } }, tail: local }
    match &f.body[0].kind {
        BirStmtKind::Let { value, .. } => match &value.kind {
            BirExprKind::Block { stmts, tail } => {
                assert_eq!(stmts.len(), 2);
                assert!(matches!(stmts[0].kind, BirStmtKind::Let { .. }));
                assert!(matches!(stmts[1].kind, BirStmtKind::For { .. }));
                assert!(tail.is_some());
            }
            other => panic!("expected Block for list comp, got {other:?}"),
        },
        other => panic!("expected Let, got {other:?}"),
    }

    // F-string expanded `PI` const and preserved `.2f` spec.
    match &f.body[1].kind {
        BirStmtKind::Expr(e) => match &e.kind {
            BirExprKind::Format { parts } => {
                assert_eq!(parts.len(), 2);
                assert_eq!(parts[0], BirFormatPart::Literal("val=".into()));
                match &parts[1] {
                    BirFormatPart::Expr { expr, spec } => {
                        assert_eq!(spec.as_deref(), Some(".2f"));
                        assert_eq!(expr.kind, BirExprKind::Lit(BirLit::Float(42.25)));
                    }
                    other => panic!("expected Format Expr, got {other:?}"),
                }
            }
            other => panic!("expected Format, got {other:?}"),
        },
        other => panic!("expected Expr stmt, got {other:?}"),
    }

    // Spawn captured outer `xs` local!
    match &f.body[2].kind {
        BirStmtKind::Spawn { captured, .. } => {
            assert_eq!(captured.len(), 1);
            assert_eq!(f.local(captured[0]).unwrap().name, "xs");
        }
        other => panic!("expected Spawn, got {other:?}"),
    }

    // Unsafe containing InlineRust.
    match &f.body[3].kind {
        BirStmtKind::UnsafeBlock { body } => {
            assert_eq!(body.len(), 1);
            assert!(
                matches!(&body[0].kind, BirStmtKind::InlineRust { code } if code == "let _ = 1;")
            );
        }
        other => panic!("expected UnsafeBlock, got {other:?}"),
    }
}

#[test]
fn lowers_optional_box_shared_and_dict_comp() {
    let mut arena = AstArena::new();
    let mut resolved = ResolvedModule::default();
    let mut typed = TypedModule::default();

    let i32_sym = arena.intern("i32");
    let f_sym = arena.intern("ptrs");
    let a_sym = arena.intern("a");
    let b_sym = arena.intern("b");
    let c_sym = arena.intern("c");
    let k_sym = arena.intern("k");
    let one_sym = arena.intern("1");
    let five_sym = arena.intern("5");

    let t_i32 = arena.alloc_type(TypeExpr {
        kind: TypeKind::Named {
            path: vec![i32_sym],
            args: vec![],
        },
        span: sp(0, 3),
    });
    let t_opt = arena.alloc_type(TypeExpr {
        kind: TypeKind::Optional(t_i32),
        span: sp(4, 8),
    });
    let t_box = arena.alloc_type(TypeExpr {
        kind: TypeKind::Box(t_i32),
        span: sp(9, 17),
    });
    let t_shared = arena.alloc_type(TypeExpr {
        kind: TypeKind::Shared(t_i32),
        span: sp(18, 29),
    });

    let f_def = resolved.alloc_def("ptrs", Some(f_sym), DefKind::Fn, None, false, sp(0, 100));
    let a_def = resolved.alloc_def(
        "a",
        Some(a_sym),
        DefKind::Local,
        Some(f_def),
        false,
        sp(30, 31),
    );
    let b_def = resolved.alloc_def(
        "b",
        Some(b_sym),
        DefKind::Local,
        Some(f_def),
        false,
        sp(40, 41),
    );
    let c_def = resolved.alloc_def(
        "c",
        Some(c_sym),
        DefKind::Local,
        Some(f_def),
        false,
        sp(50, 51),
    );
    let k_def = resolved.alloc_def(
        "k",
        Some(k_sym),
        DefKind::Local,
        Some(f_def),
        false,
        sp(60, 61),
    );

    let five_e1 = arena.alloc_expr(Expr {
        kind: ExprKind::Literal(Literal::Int(five_sym)),
        span: sp(35, 36),
    });
    let five_e2 = arena.alloc_expr(Expr {
        kind: ExprKind::Literal(Literal::Int(five_sym)),
        span: sp(45, 46),
    });
    let five_e3 = arena.alloc_expr(Expr {
        kind: ExprKind::Literal(Literal::Int(five_sym)),
        span: sp(55, 56),
    });

    let a_t = arena.alloc_expr(Expr {
        kind: ExprKind::Ident(a_sym),
        span: sp(30, 31),
    });
    let b_t = arena.alloc_expr(Expr {
        kind: ExprKind::Ident(b_sym),
        span: sp(40, 41),
    });
    let c_t = arena.alloc_expr(Expr {
        kind: ExprKind::Ident(c_sym),
        span: sp(50, 51),
    });

    let sa = arena.alloc_stmt(Stmt {
        kind: StmtKind::Assign {
            target: a_t,
            ty: Some(t_opt),
            value: five_e1,
        },
        span: sp(30, 36),
    });
    let sb = arena.alloc_stmt(Stmt {
        kind: StmtKind::Assign {
            target: b_t,
            ty: Some(t_box),
            value: five_e2,
        },
        span: sp(40, 46),
    });
    let sc = arena.alloc_stmt(Stmt {
        kind: StmtKind::Assign {
            target: c_t,
            ty: Some(t_shared),
            value: five_e3,
        },
        span: sp(50, 56),
    });
    resolved.local_intro_stmts.insert(sa, a_def);
    resolved.local_intro_stmts.insert(sb, b_def);
    resolved.local_intro_stmts.insert(sc, c_def);

    // Dict comprehension: {k: k + 1 for k in 1..5}
    let k_pat = arena.alloc_pattern(Pattern {
        kind: PatternKind::Ident(k_sym),
        span: sp(60, 61),
    });
    resolved.pattern_resolutions.insert(k_pat, k_def);
    typed.pattern_types.insert(k_pat, BirType::I32);
    let one_e = arena.alloc_expr(Expr {
        kind: ExprKind::Literal(Literal::Int(one_sym)),
        span: sp(65, 66),
    });
    let range_e = arena.alloc_expr(Expr {
        kind: ExprKind::Range {
            start: Some(one_e),
            end: Some(five_e1),
            inclusive: false,
        },
        span: sp(65, 69),
    });
    let k_e1 = arena.alloc_expr(Expr {
        kind: ExprKind::Ident(k_sym),
        span: sp(70, 71),
    });
    let k_e2 = arena.alloc_expr(Expr {
        kind: ExprKind::Ident(k_sym),
        span: sp(72, 73),
    });
    resolved.expr_resolutions.insert(k_e1, k_def);
    resolved.expr_resolutions.insert(k_e2, k_def);
    let k_plus_1 = arena.alloc_expr(Expr {
        kind: ExprKind::Binary {
            op: BinaryOp::Add,
            lhs: k_e2,
            rhs: one_e,
        },
        span: sp(72, 77),
    });
    let dcomp = arena.alloc_expr(Expr {
        kind: ExprKind::DictComp {
            key: k_e1,
            value: k_plus_1,
            clauses: vec![CompClause {
                pattern: k_pat,
                iter: range_e,
                cond: None,
                span: sp(60, 77),
            }],
        },
        span: sp(58, 78),
    });
    typed
        .expr_types
        .insert(dcomp, BirType::dict(BirType::I32, BirType::I32));
    let sd = arena.alloc_stmt(Stmt {
        kind: StmtKind::Expr(dcomp),
        span: sp(58, 78),
    });

    let f_item = arena.alloc_item(Item {
        kind: ItemKind::Fn(FnDecl {
            vis: Visibility::Private,
            is_async: false,
            name: f_sym,
            generics: vec![],
            self_param: None,
            params: vec![],
            ret_ty: None,
            raises_ty: None,
            body: Some(Block {
                stmts: vec![sa, sb, sc, sd],
                tail: None,
                span: sp(25, 90),
            }),
            span: sp(0, 100),
        }),
        span: sp(0, 100),
    });
    resolved.item_defs.insert(f_item, f_def);

    let module = Module {
        file: FileId(0),
        items: vec![f_item],
        span: sp(0, 100),
    };
    let mut diags = DiagnosticBag::new();
    let bir = lower("ptrs", &arena, &module, &resolved, &typed, &mut diags);

    let func = &bir.functions[0];
    // a: i32? = 5 -> auto-coerced to Some(5)
    assert!(
        matches!(&func.body[0].kind, BirStmtKind::Let { value, .. } if matches!(value.kind, BirExprKind::Some(_)))
    );
    // b: box[i32] = 5 -> explicit WrapPtr(Box, implicit: false)
    assert!(matches!(
        &func.body[1].kind,
        BirStmtKind::Let { value, .. }
            if matches!(value.kind, BirExprKind::WrapPtr { kind: SmartPtrKind::Box, implicit: false, .. })
    ));
    assert_eq!(func.locals[1].ptr, SmartPtrKind::Box);
    // c: shared[i32] = 5 -> explicit WrapPtr(Rc, implicit: false)
    assert!(matches!(
        &func.body[2].kind,
        BirStmtKind::Let { value, .. }
            if matches!(value.kind, BirExprKind::WrapPtr { kind: SmartPtrKind::Rc, implicit: false, .. })
    ));
    assert_eq!(func.locals[2].ptr, SmartPtrKind::Rc);
    // Dict comp lowered to Block with Dict init + For loop calling insert.
    match &func.body[3].kind {
        BirStmtKind::Expr(e) => match &e.kind {
            BirExprKind::Block { stmts, tail } => {
                assert!(matches!(stmts[0].kind, BirStmtKind::Let { .. }));
                assert!(matches!(stmts[1].kind, BirStmtKind::For { .. }));
                assert!(tail.is_some());
            }
            other => panic!("expected Block for dict comp, got {other:?}"),
        },
        other => panic!("expected Expr stmt, got {other:?}"),
    }

    // Verify BinOp coverage check on the add inside dict comp.
    let printed = pretty_print(&bir);
    assert!(printed.contains("wrap<Box>(5)"));
    assert!(printed.contains("wrap<Rc>(5)"));
    assert!(printed.contains("Some(5)"));
    assert_eq!(BirBinOp::Add.as_str(), "+");
}

#[test]
fn lowers_protocols_impls_if_elif_while_with_and_tuple_let() {
    let mut arena = AstArena::new();
    let mut resolved = ResolvedModule::default();
    let mut typed = TypedModule::default();

    let show_sym = arena.intern("Show");
    let fmt_sym = arena.intern("fmt");
    let bag_sym = arena.intern("Bag");
    let dict_sym = arena.intern("items");
    let str_sym = arena.intern("str");
    let i32_sym = arena.intern("i32");
    let run_sym = arena.intern("run");
    let x_sym = arena.intern("x");
    let a_sym = arena.intern("a");
    let b_sym = arena.intern("b");
    let res_sym = arena.intern("res");
    let one_sym = arena.intern("1");
    let two_sym = arena.intern("2");
    let zero_sym = arena.intern("0");
    let true_sym = arena.intern("ok");

    let t_str = arena.alloc_type(TypeExpr {
        kind: TypeKind::Named {
            path: vec![str_sym],
            args: vec![],
        },
        span: sp(0, 3),
    });
    let t_i32 = arena.alloc_type(TypeExpr {
        kind: TypeKind::Named {
            path: vec![i32_sym],
            args: vec![],
        },
        span: sp(4, 7),
    });
    let t_dict = arena.alloc_type(TypeExpr {
        kind: TypeKind::Dict {
            key: t_str,
            value: t_i32,
        },
        span: sp(8, 18),
    });
    let t_bag = arena.alloc_type(TypeExpr {
        kind: TypeKind::Named {
            path: vec![bag_sym],
            args: vec![],
        },
        span: sp(19, 22),
    });
    let t_show = arena.alloc_type(TypeExpr {
        kind: TypeKind::Named {
            path: vec![show_sym],
            args: vec![],
        },
        span: sp(23, 27),
    });

    // struct Bag { items: {str: i32} } -> should derive Debug, Clone, PartialEq, Eq, Default (NOT Hash because Dict!)
    let bag_item = arena.alloc_item(Item {
        kind: ItemKind::Struct(StructDecl {
            vis: Visibility::Public,
            name: bag_sym,
            generics: vec![],
            protocols: vec![],
            fields: vec![FieldDecl {
                vis: Visibility::Public,
                name: dict_sym,
                ty: Some(t_dict),
                default: None,
                span: sp(30, 45),
            }],
            methods: vec![],
            span: sp(28, 50),
        }),
        span: sp(28, 50),
    });
    let bag_def = resolved.alloc_def(
        "Bag",
        Some(bag_sym),
        DefKind::Struct,
        None,
        true,
        sp(28, 50),
    );
    resolved.item_defs.insert(bag_item, bag_def);

    // protocol Show: def fmt(self) -> str
    let proto_item = arena.alloc_item(Item {
        kind: ItemKind::Protocol(ProtocolDecl {
            vis: Visibility::Public,
            name: show_sym,
            generics: vec![],
            super_protocols: vec![],
            methods: vec![FnDecl {
                vis: Visibility::Public,
                is_async: false,
                name: fmt_sym,
                generics: vec![],
                self_param: Some(SelfParam { span: sp(60, 64) }),
                params: vec![],
                ret_ty: Some(t_str),
                raises_ty: None,
                body: None,
                span: sp(55, 72),
            }],
            span: sp(52, 75),
        }),
        span: sp(52, 75),
    });
    let proto_def = resolved.alloc_def(
        "Show",
        Some(show_sym),
        DefKind::Protocol,
        None,
        true,
        sp(52, 75),
    );
    resolved.item_defs.insert(proto_item, proto_def);

    // impl Show for Bag: def fmt(self) -> str: return "ok"
    let ok_e = arena.alloc_expr(Expr {
        kind: ExprKind::Literal(Literal::Str(true_sym)),
        span: sp(95, 99),
    });
    typed.expr_types.insert(ok_e, BirType::Str);
    let ret_ok = arena.alloc_stmt(Stmt {
        kind: StmtKind::Return(Some(ok_e)),
        span: sp(88, 99),
    });
    let impl_item = arena.alloc_item(Item {
        kind: ItemKind::Impl(ImplDecl {
            generics: vec![],
            protocol: Some(t_show),
            target: t_bag,
            methods: vec![FnDecl {
                vis: Visibility::Private,
                is_async: false,
                name: fmt_sym,
                generics: vec![],
                self_param: Some(SelfParam { span: sp(82, 86) }),
                params: vec![],
                ret_ty: Some(t_str),
                raises_ty: None,
                body: Some(Block {
                    stmts: vec![ret_ok],
                    tail: None,
                    span: sp(87, 100),
                }),
                span: sp(78, 100),
            }],
            span: sp(76, 102),
        }),
        span: sp(76, 102),
    });

    // def run(): let (a, b) = (1, 2); if a == 0: pass elif a == 1: pass else: pass; while false: break; with 1 as res: pass
    let run_def = resolved.alloc_def("run", Some(run_sym), DefKind::Fn, None, false, sp(110, 200));
    let a_def = resolved.alloc_def(
        "a",
        Some(a_sym),
        DefKind::Local,
        Some(run_def),
        false,
        sp(120, 121),
    );
    let b_def = resolved.alloc_def(
        "b",
        Some(b_sym),
        DefKind::Local,
        Some(run_def),
        false,
        sp(123, 124),
    );
    let res_def = resolved.alloc_def(
        "res",
        Some(res_sym),
        DefKind::Local,
        Some(run_def),
        false,
        sp(180, 190),
    );
    resolved.decl_defs.insert(sp(180, 190), res_def);
    let _ = x_sym;

    let pat_a = arena.alloc_pattern(Pattern {
        kind: PatternKind::Ident(a_sym),
        span: sp(120, 121),
    });
    let pat_b = arena.alloc_pattern(Pattern {
        kind: PatternKind::Ident(b_sym),
        span: sp(123, 124),
    });
    resolved.pattern_resolutions.insert(pat_a, a_def);
    resolved.pattern_resolutions.insert(pat_b, b_def);
    let tup_pat = arena.alloc_pattern(Pattern {
        kind: PatternKind::Tuple(vec![pat_a, pat_b]),
        span: sp(119, 125),
    });
    let e1 = arena.alloc_expr(Expr {
        kind: ExprKind::Literal(Literal::Int(one_sym)),
        span: sp(129, 130),
    });
    let e2 = arena.alloc_expr(Expr {
        kind: ExprKind::Literal(Literal::Int(two_sym)),
        span: sp(132, 133),
    });
    let e0 = arena.alloc_expr(Expr {
        kind: ExprKind::Literal(Literal::Int(zero_sym)),
        span: sp(142, 143),
    });
    let tup_val = arena.alloc_expr(Expr {
        kind: ExprKind::Tuple(vec![e1, e2]),
        span: sp(128, 134),
    });
    typed
        .expr_types
        .insert(tup_val, BirType::Tuple(vec![BirType::I32, BirType::I32]));
    let s_let = arena.alloc_stmt(Stmt {
        kind: StmtKind::Let {
            pattern: tup_pat,
            ty: None,
            value: tup_val,
        },
        span: sp(115, 134),
    });

    let a_ref = arena.alloc_expr(Expr {
        kind: ExprKind::Ident(a_sym),
        span: sp(138, 139),
    });
    resolved.expr_resolutions.insert(a_ref, a_def);
    let c1 = arena.alloc_expr(Expr {
        kind: ExprKind::Binary {
            op: BinaryOp::Eq,
            lhs: a_ref,
            rhs: e0,
        },
        span: sp(138, 143),
    });
    let c2 = arena.alloc_expr(Expr {
        kind: ExprKind::Binary {
            op: BinaryOp::Eq,
            lhs: a_ref,
            rhs: e1,
        },
        span: sp(150, 155),
    });
    let pass = arena.alloc_stmt(Stmt {
        kind: StmtKind::Pass,
        span: sp(145, 149),
    });
    let s_if = arena.alloc_stmt(Stmt {
        kind: StmtKind::If {
            cond: c1,
            then_block: Block {
                stmts: vec![pass],
                tail: None,
                span: sp(145, 149),
            },
            elifs: vec![(
                c2,
                Block {
                    stmts: vec![pass],
                    tail: None,
                    span: sp(156, 160),
                },
            )],
            else_block: Some(Block {
                stmts: vec![pass],
                tail: None,
                span: sp(162, 166),
            }),
        },
        span: sp(135, 166),
    });

    let false_e = arena.alloc_expr(Expr {
        kind: ExprKind::Literal(Literal::Bool(false)),
        span: sp(170, 175),
    });
    let brk = arena.alloc_stmt(Stmt {
        kind: StmtKind::Break(None),
        span: sp(176, 179),
    });
    let s_while = arena.alloc_stmt(Stmt {
        kind: StmtKind::While {
            cond: false_e,
            body: Block {
                stmts: vec![brk],
                tail: None,
                span: sp(176, 179),
            },
        },
        span: sp(168, 179),
    });

    let s_with = arena.alloc_stmt(Stmt {
        kind: StmtKind::With {
            items: vec![WithItem {
                expr: e1,
                binding: Some(res_sym),
                span: sp(180, 190),
            }],
            body: Block {
                stmts: vec![pass],
                tail: None,
                span: sp(192, 196),
            },
        },
        span: sp(180, 196),
    });

    let run_item = arena.alloc_item(Item {
        kind: ItemKind::Fn(FnDecl {
            vis: Visibility::Private,
            is_async: false,
            name: run_sym,
            generics: vec![],
            self_param: None,
            params: vec![],
            ret_ty: None,
            raises_ty: None,
            body: Some(Block {
                stmts: vec![s_let, s_if, s_while, s_with],
                tail: None,
                span: sp(114, 200),
            }),
            span: sp(110, 200),
        }),
        span: sp(110, 200),
    });
    resolved.item_defs.insert(run_item, run_def);

    let module = Module {
        file: FileId(0),
        items: vec![bag_item, proto_item, impl_item, run_item],
        span: sp(0, 200),
    };
    let mut diags = DiagnosticBag::new();
    let bir = lower("proto_impl", &arena, &module, &resolved, &typed, &mut diags);

    assert!(!diags.has_errors());
    assert_eq!(bir.protocols.len(), 1);
    assert_eq!(bir.impls.len(), 1);
    assert_eq!(bir.impls[0].methods, vec![FnId(0)]);
    // Bag has a Dict field -> NO Hash derive!
    assert_eq!(
        bir.structs[0].derives,
        vec![
            DeriveKind::Debug,
            DeriveKind::Clone,
            DeriveKind::PartialEq,
            DeriveKind::Eq,
            DeriveKind::Default,
        ]
    );

    let run_fn = bir.function(FnId(1)).unwrap();
    // Tuple let destructured into tmp + a + b (3 Let stmts), followed by If (with nested elif If), While, WithScope.
    assert!(matches!(run_fn.body[0].kind, BirStmtKind::Let { .. }));
    assert!(matches!(run_fn.body[1].kind, BirStmtKind::Let { .. }));
    assert!(matches!(run_fn.body[2].kind, BirStmtKind::Let { .. }));
    match &run_fn.body[3].kind {
        BirStmtKind::If { else_body, .. } => {
            assert_eq!(else_body.len(), 1);
            assert!(matches!(else_body[0].kind, BirStmtKind::If { .. }));
        }
        other => panic!("expected nested If for elif, got {other:?}"),
    }
    assert!(matches!(run_fn.body[4].kind, BirStmtKind::While { .. }));
    assert!(matches!(
        run_fn.body[5].kind,
        BirStmtKind::WithScope {
            binding: Some(_),
            ..
        }
    ));
}

#[test]
fn lowers_positional_args_and_patterns_on_named_enum_variants() {
    let mut arena = AstArena::new();
    let mut resolved = ResolvedModule::default();
    let mut typed = TypedModule::default();

    let shape_sym = arena.intern("Shape");
    let rect_sym = arena.intern("Rect");
    let pair_sym = arena.intern("Pair");
    let w_sym = arena.intern("w");
    let h_sym = arena.intern("h");
    let a_sym = arena.intern("a");
    let b_sym = arena.intern("b");
    let s_sym = arena.intern("s");
    let i32_sym = arena.intern("i32");
    let three_sym = arena.intern("3");
    let four_sym = arena.intern("4");
    let make_sym = arena.intern("make_and_match");

    let t_i32 = arena.alloc_type(TypeExpr {
        kind: TypeKind::Named {
            path: vec![i32_sym],
            args: vec![],
        },
        span: sp(10, 13),
    });

    let shape_def = resolved.alloc_def(
        "Shape",
        Some(shape_sym),
        DefKind::Enum,
        None,
        true,
        sp(0, 60),
    );
    let rect_def = resolved.alloc_def(
        "Rect",
        Some(rect_sym),
        DefKind::Variant,
        Some(shape_def),
        true,
        sp(15, 35),
    );
    let pair_def = resolved.alloc_def(
        "Pair",
        Some(pair_sym),
        DefKind::Variant,
        Some(shape_def),
        true,
        sp(36, 55),
    );
    resolved.decl_defs.insert(sp(15, 35), rect_def);
    resolved.decl_defs.insert(sp(36, 55), pair_def);

    let shape_ty = BirType::Enum {
        id: bag_bir::EnumId(0),
        name: "Shape".into(),
        type_args: vec![],
    };
    typed.enums.insert(
        shape_def,
        EnumTypeInfo {
            def_id: shape_def,
            name: "Shape".into(),
            is_pub: true,
            generics: vec![],
            variants: vec![
                VariantTypeInfo {
                    def_id: rect_def,
                    name: "Rect".into(),
                    fields: vec![("w".into(), BirType::I32), ("h".into(), BirType::I32)],
                },
                VariantTypeInfo {
                    def_id: pair_def,
                    name: "Pair".into(),
                    fields: vec![("0".into(), BirType::I32), ("1".into(), BirType::I32)],
                },
            ],
            derives: vec![],
            methods: vec![],
        },
    );

    let enum_item = arena.alloc_item(Item {
        kind: ItemKind::Enum(EnumDecl {
            vis: Visibility::Public,
            name: shape_sym,
            generics: vec![],
            variants: vec![
                VariantDecl {
                    name: rect_sym,
                    fields: VariantFields::Tuple(vec![
                        VariantField {
                            name: Some(w_sym),
                            ty: t_i32,
                            span: sp(20, 26),
                        },
                        VariantField {
                            name: Some(h_sym),
                            ty: t_i32,
                            span: sp(28, 34),
                        },
                    ]),
                    span: sp(15, 35),
                },
                VariantDecl {
                    name: pair_sym,
                    fields: VariantFields::Tuple(vec![
                        VariantField {
                            name: None,
                            ty: t_i32,
                            span: sp(41, 44),
                        },
                        VariantField {
                            name: None,
                            ty: t_i32,
                            span: sp(46, 49),
                        },
                    ]),
                    span: sp(36, 55),
                },
            ],
            methods: vec![],
            span: sp(0, 60),
        }),
        span: sp(0, 60),
    });
    resolved.item_defs.insert(enum_item, shape_def);

    // Build `let s = Shape.Rect(3, 4); match s { Shape.Rect(w, h) => w, Shape.Pair(a, b) => a }`
    let fn_def = resolved.alloc_def(
        "make_and_match",
        Some(make_sym),
        DefKind::Fn,
        None,
        true,
        sp(70, 200),
    );
    let s_def = resolved.alloc_def(
        "s",
        Some(s_sym),
        DefKind::Local,
        Some(fn_def),
        false,
        sp(80, 81),
    );
    let w_def = resolved.alloc_def(
        "w",
        Some(w_sym),
        DefKind::Local,
        Some(fn_def),
        false,
        sp(115, 116),
    );
    let h_def = resolved.alloc_def(
        "h",
        Some(h_sym),
        DefKind::Local,
        Some(fn_def),
        false,
        sp(118, 119),
    );
    let a_def = resolved.alloc_def(
        "a",
        Some(a_sym),
        DefKind::Local,
        Some(fn_def),
        false,
        sp(145, 146),
    );
    let b_def = resolved.alloc_def(
        "b",
        Some(b_sym),
        DefKind::Local,
        Some(fn_def),
        false,
        sp(148, 149),
    );
    typed.def_types.insert(s_def, shape_ty.clone());

    let shape_ref = arena.alloc_expr(Expr {
        kind: ExprKind::Ident(shape_sym),
        span: sp(84, 89),
    });
    resolved.expr_resolutions.insert(shape_ref, shape_def);
    let rect_field = arena.alloc_expr(Expr {
        kind: ExprKind::Field {
            object: shape_ref,
            field: rect_sym,
        },
        span: sp(84, 94),
    });
    resolved.expr_resolutions.insert(rect_field, rect_def);
    let three_e = arena.alloc_expr(Expr {
        kind: ExprKind::Literal(Literal::Int(three_sym)),
        span: sp(95, 96),
    });
    let four_e = arena.alloc_expr(Expr {
        kind: ExprKind::Literal(Literal::Int(four_sym)),
        span: sp(98, 99),
    });
    typed.expr_types.insert(three_e, BirType::I32);
    typed.expr_types.insert(four_e, BirType::I32);
    let rect_ctor = arena.alloc_expr(Expr {
        kind: ExprKind::Call {
            callee: rect_field,
            type_args: vec![],
            args: vec![
                CallArg {
                    name: None,
                    value: three_e,
                    span: sp(95, 96),
                },
                CallArg {
                    name: None,
                    value: four_e,
                    span: sp(98, 99),
                },
            ],
        },
        span: sp(84, 100),
    });
    typed.expr_types.insert(rect_ctor, shape_ty.clone());
    let s_pat = arena.alloc_pattern(Pattern {
        kind: PatternKind::Ident(s_sym),
        span: sp(80, 81),
    });
    resolved.pattern_resolutions.insert(s_pat, s_def);
    let let_s = arena.alloc_stmt(Stmt {
        kind: StmtKind::Let {
            pattern: s_pat,
            ty: None,
            value: rect_ctor,
        },
        span: sp(76, 100),
    });

    // Also positional `Shape.Pair(3, 4)` should stay `None` (tuple variant).
    let pair_field = arena.alloc_expr(Expr {
        kind: ExprKind::Field {
            object: shape_ref,
            field: pair_sym,
        },
        span: sp(101, 111),
    });
    resolved.expr_resolutions.insert(pair_field, pair_def);
    let pair_ctor = arena.alloc_expr(Expr {
        kind: ExprKind::Call {
            callee: pair_field,
            type_args: vec![],
            args: vec![
                CallArg {
                    name: None,
                    value: three_e,
                    span: sp(105, 106),
                },
                CallArg {
                    name: None,
                    value: four_e,
                    span: sp(108, 109),
                },
            ],
        },
        span: sp(101, 112),
    });
    typed.expr_types.insert(pair_ctor, shape_ty.clone());
    let expr_pair = arena.alloc_stmt(Stmt {
        kind: StmtKind::Expr(pair_ctor),
        span: sp(101, 112),
    });

    let scrut = arena.alloc_expr(Expr {
        kind: ExprKind::Ident(s_sym),
        span: sp(112, 113),
    });
    resolved.expr_resolutions.insert(scrut, s_def);
    typed.expr_types.insert(scrut, shape_ty.clone());

    let pw = arena.alloc_pattern(Pattern {
        kind: PatternKind::Ident(w_sym),
        span: sp(115, 116),
    });
    let ph = arena.alloc_pattern(Pattern {
        kind: PatternKind::Ident(h_sym),
        span: sp(118, 119),
    });
    resolved.pattern_resolutions.insert(pw, w_def);
    resolved.pattern_resolutions.insert(ph, h_def);
    let rect_pat = arena.alloc_pattern(Pattern {
        kind: PatternKind::Variant {
            path: vec![shape_sym, rect_sym],
            fields: vec![
                FieldPattern {
                    name: None,
                    pattern: pw,
                    span: sp(115, 116),
                },
                FieldPattern {
                    name: None,
                    pattern: ph,
                    span: sp(118, 119),
                },
            ],
            has_rest: false,
        },
        span: sp(113, 120),
    });
    resolved.pattern_resolutions.insert(rect_pat, rect_def);

    let pa = arena.alloc_pattern(Pattern {
        kind: PatternKind::Ident(a_sym),
        span: sp(145, 146),
    });
    let pb = arena.alloc_pattern(Pattern {
        kind: PatternKind::Ident(b_sym),
        span: sp(148, 149),
    });
    resolved.pattern_resolutions.insert(pa, a_def);
    resolved.pattern_resolutions.insert(pb, b_def);
    let pair_pat = arena.alloc_pattern(Pattern {
        kind: PatternKind::Variant {
            path: vec![shape_sym, pair_sym],
            fields: vec![
                FieldPattern {
                    name: None,
                    pattern: pa,
                    span: sp(145, 146),
                },
                FieldPattern {
                    name: None,
                    pattern: pb,
                    span: sp(148, 149),
                },
            ],
            has_rest: false,
        },
        span: sp(140, 150),
    });
    resolved.pattern_resolutions.insert(pair_pat, pair_def);

    let w_ref = arena.alloc_expr(Expr {
        kind: ExprKind::Ident(w_sym),
        span: sp(128, 129),
    });
    resolved.expr_resolutions.insert(w_ref, w_def);
    let ret_w = arena.alloc_stmt(Stmt {
        kind: StmtKind::Return(Some(w_ref)),
        span: sp(121, 129),
    });
    let a_ref = arena.alloc_expr(Expr {
        kind: ExprKind::Ident(a_sym),
        span: sp(158, 159),
    });
    resolved.expr_resolutions.insert(a_ref, a_def);
    let ret_a = arena.alloc_stmt(Stmt {
        kind: StmtKind::Return(Some(a_ref)),
        span: sp(151, 159),
    });

    let match_s = arena.alloc_stmt(Stmt {
        kind: StmtKind::Match {
            scrutinee: scrut,
            arms: vec![
                MatchArm {
                    pattern: rect_pat,
                    guard: None,
                    body: Block {
                        stmts: vec![ret_w],
                        tail: None,
                        span: sp(121, 129),
                    },
                    span: sp(113, 129),
                },
                MatchArm {
                    pattern: pair_pat,
                    guard: None,
                    body: Block {
                        stmts: vec![ret_a],
                        tail: None,
                        span: sp(151, 159),
                    },
                    span: sp(140, 159),
                },
            ],
        },
        span: sp(110, 165),
    });

    let fn_item = arena.alloc_item(Item {
        kind: ItemKind::Fn(FnDecl {
            vis: Visibility::Public,
            is_async: false,
            name: make_sym,
            generics: vec![],
            self_param: None,
            params: vec![],
            ret_ty: Some(t_i32),
            raises_ty: None,
            body: Some(Block {
                stmts: vec![let_s, expr_pair, match_s],
                tail: None,
                span: sp(75, 170),
            }),
            span: sp(70, 170),
        }),
        span: sp(70, 170),
    });
    resolved.item_defs.insert(fn_item, fn_def);

    let module = Module {
        file: FileId(0),
        items: vec![enum_item, fn_item],
        span: sp(0, 170),
    };
    let mut diags = DiagnosticBag::new();
    let bir = lower("enum_pos", &arena, &module, &resolved, &typed, &mut diags);

    assert!(!diags.has_errors());
    let f = &bir.functions[0];
    // Named variant `Shape.Rect(3, 4)` populates field names `Some("w")`, `Some("h")`.
    match &f.body[0].kind {
        BirStmtKind::Let { value, .. } => match &value.kind {
            BirExprKind::EnumInit {
                variant, fields, ..
            } => {
                assert_eq!(variant, "Rect");
                assert_eq!(fields[0].0.as_deref(), Some("w"));
                assert_eq!(fields[1].0.as_deref(), Some("h"));
            }
            other => panic!("expected EnumInit, got {other:?}"),
        },
        other => panic!("expected Let, got {other:?}"),
    }
    // Tuple variant `Shape.Pair(3, 4)` keeps field names as `None`.
    match &f.body[1].kind {
        BirStmtKind::Expr(e) => match &e.kind {
            BirExprKind::EnumInit {
                variant, fields, ..
            } => {
                assert_eq!(variant, "Pair");
                assert_eq!(fields[0].0, None);
                assert_eq!(fields[1].0, None);
            }
            other => panic!("expected EnumInit, got {other:?}"),
        },
        other => panic!("expected Expr, got {other:?}"),
    }
    // Match arm patterns mirror named vs tuple variant fields.
    match &f.body[2].kind {
        BirStmtKind::Match { arms, .. } => {
            match &arms[0].pattern {
                BirPattern::Variant {
                    variant, fields, ..
                } => {
                    assert_eq!(variant, "Rect");
                    assert_eq!(fields[0].0.as_deref(), Some("w"));
                    assert_eq!(fields[1].0.as_deref(), Some("h"));
                }
                other => panic!("expected Variant pattern, got {other:?}"),
            }
            match &arms[1].pattern {
                BirPattern::Variant {
                    variant, fields, ..
                } => {
                    assert_eq!(variant, "Pair");
                    assert_eq!(fields[0].0, None);
                    assert_eq!(fields[1].0, None);
                }
                other => panic!("expected Variant pattern, got {other:?}"),
            }
        }
        other => panic!("expected Match, got {other:?}"),
    }
}
