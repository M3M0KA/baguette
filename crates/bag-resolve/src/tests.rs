use bag_ast::*;
use bag_diag::{codes, DiagnosticBag};
use bag_span::{FileId, Span};

use crate::{resolve, DefKind};

struct TestBuilder {
    arena: AstArena,
    file: FileId,
    next_off: u32,
}

impl TestBuilder {
    fn new() -> Self {
        Self {
            arena: AstArena::new(),
            file: FileId(0),
            next_off: 0,
        }
    }

    fn span(&mut self) -> Span {
        let start = self.next_off;
        self.next_off += 4;
        Span::new(self.file, start, start + 3)
    }

    fn sym(&mut self, s: &str) -> Symbol {
        self.arena.intern(s)
    }

    fn ty_named(&mut self, name: &str) -> TypeId {
        let s = self.sym(name);
        let sp = self.span();
        self.arena.alloc_type(TypeExpr {
            kind: TypeKind::Named {
                path: vec![s],
                args: vec![],
            },
            span: sp,
        })
    }

    fn expr_ident(&mut self, name: &str) -> ExprId {
        let s = self.sym(name);
        let sp = self.span();
        self.arena.alloc_expr(Expr {
            kind: ExprKind::Ident(s),
            span: sp,
        })
    }

    fn expr_int(&mut self, text: &str) -> ExprId {
        let s = self.sym(text);
        let sp = self.span();
        self.arena.alloc_expr(Expr {
            kind: ExprKind::Literal(Literal::Int(s)),
            span: sp,
        })
    }

    fn expr_str(&mut self, text: &str) -> ExprId {
        let s = self.sym(text);
        let sp = self.span();
        self.arena.alloc_expr(Expr {
            kind: ExprKind::Literal(Literal::Str(s)),
            span: sp,
        })
    }

    fn expr_call(&mut self, callee: ExprId, args: Vec<ExprId>) -> ExprId {
        let call_args = args
            .into_iter()
            .map(|v| CallArg {
                name: None,
                value: v,
                span: self.span(),
            })
            .collect();
        let sp = self.span();
        self.arena.alloc_expr(Expr {
            kind: ExprKind::Call {
                callee,
                type_args: vec![],
                args: call_args,
            },
            span: sp,
        })
    }

    fn stmt(&mut self, kind: StmtKind) -> StmtId {
        let sp = self.span();
        self.arena.alloc_stmt(Stmt { kind, span: sp })
    }

    fn block(&mut self, stmts: Vec<StmtId>) -> Block {
        Block {
            stmts,
            tail: None,
            span: self.span(),
        }
    }

    fn module(&mut self, items: Vec<ItemId>) -> Module {
        Module {
            file: self.file,
            items,
            span: self.span(),
        }
    }
}

#[test]
fn resolves_builtins_and_hello_world() {
    let mut b = TestBuilder::new();
    let print_e = b.expr_ident("print");
    let msg_e = b.expr_str("hello, baguette!");
    let call_e = b.expr_call(print_e, vec![msg_e]);
    let s = b.stmt(StmtKind::Expr(call_e));
    let body = b.block(vec![s]);
    let main_sym = b.sym("main");
    let fn_sp = b.span();
    let main_item = b.arena.alloc_item(Item {
        kind: ItemKind::Fn(FnDecl {
            vis: Visibility::Public,
            is_async: false,
            name: main_sym,
            generics: vec![],
            self_param: None,
            params: vec![],
            ret_ty: None,
            raises_ty: None,
            body: Some(body),
            span: fn_sp,
        }),
        span: fn_sp,
    });
    let module = b.module(vec![main_item]);
    let mut diags = DiagnosticBag::new();

    let resolved = resolve(&b.arena, &module, &mut diags);
    assert!(
        !diags.has_errors(),
        "unexpected errors: {:?}",
        diags.diagnostics()
    );

    let main_def = resolved.item_defs[&main_item];
    assert_eq!(resolved.def(main_def).kind, DefKind::Fn);
    assert_eq!(resolved.top_level_defs[&main_sym], main_def);

    let print_def = resolved.expr_resolutions[&print_e];
    assert_eq!(resolved.def(print_def).kind, DefKind::Builtin);
    assert_eq!(resolved.def(print_def).name, "print");
}

#[test]
fn resolves_forward_references_and_mutual_recursion() {
    let mut b = TestBuilder::new();

    // def is_even(n: int) -> bool: return is_odd(n)
    let is_odd_ref = b.expr_ident("is_odd");
    let n_ref_1 = b.expr_ident("n");
    let call_odd = b.expr_call(is_odd_ref, vec![n_ref_1]);
    let ret_1 = b.stmt(StmtKind::Return(Some(call_odd)));
    let body_1 = b.block(vec![ret_1]);
    let n_sym = b.sym("n");
    let p1_ty = b.ty_named("int");
    let r1_ty = b.ty_named("bool");
    let p1_sp = b.span();
    let fn1_sym = b.sym("is_even");
    let fn1_sp = b.span();
    let fn1 = b.arena.alloc_item(Item {
        kind: ItemKind::Fn(FnDecl {
            vis: Visibility::Private,
            is_async: false,
            name: fn1_sym,
            generics: vec![],
            self_param: None,
            params: vec![Param {
                name: n_sym,
                ty: Some(p1_ty),
                default: None,
                span: p1_sp,
            }],
            ret_ty: Some(r1_ty),
            raises_ty: None,
            body: Some(body_1),
            span: fn1_sp,
        }),
        span: fn1_sp,
    });

    // def is_odd(n: int) -> bool: return is_even(n)
    let is_even_ref = b.expr_ident("is_even");
    let n_ref_2 = b.expr_ident("n");
    let call_even = b.expr_call(is_even_ref, vec![n_ref_2]);
    let ret_2 = b.stmt(StmtKind::Return(Some(call_even)));
    let body_2 = b.block(vec![ret_2]);
    let p2_ty = b.ty_named("int");
    let r2_ty = b.ty_named("bool");
    let p2_sp = b.span();
    let fn2_sym = b.sym("is_odd");
    let fn2_sp = b.span();
    let fn2 = b.arena.alloc_item(Item {
        kind: ItemKind::Fn(FnDecl {
            vis: Visibility::Private,
            is_async: false,
            name: fn2_sym,
            generics: vec![],
            self_param: None,
            params: vec![Param {
                name: n_sym,
                ty: Some(p2_ty),
                default: None,
                span: p2_sp,
            }],
            ret_ty: Some(r2_ty),
            raises_ty: None,
            body: Some(body_2),
            span: fn2_sp,
        }),
        span: fn2_sp,
    });

    let module = b.module(vec![fn1, fn2]);
    let mut diags = DiagnosticBag::new();
    let resolved = resolve(&b.arena, &module, &mut diags);

    assert!(
        !diags.has_errors(),
        "unexpected errors: {:?}",
        diags.diagnostics()
    );
    assert_eq!(
        resolved.expr_resolutions[&is_odd_ref],
        resolved.item_defs[&fn2]
    );
    assert_eq!(
        resolved.expr_resolutions[&is_even_ref],
        resolved.item_defs[&fn1]
    );
    assert_eq!(
        resolved.expr_resolutions[&n_ref_1],
        resolved.decl_defs[&p1_sp]
    );
    assert_eq!(
        resolved.expr_resolutions[&n_ref_2],
        resolved.decl_defs[&p2_sp]
    );
    assert_eq!(resolved.def(resolved.type_resolutions[&p1_ty]).name, "int");
}

#[test]
fn distinguishes_first_assignment_from_reassignment() {
    let mut b = TestBuilder::new();

    // def counter():
    //     total = 0
    //     while true:
    //         total = total + 1
    //         x = 5
    //         break
    let total_lhs1 = b.expr_ident("total");
    let zero = b.expr_int("0");
    let stmt_init = b.stmt(StmtKind::Assign {
        target: total_lhs1,
        ty: None,
        value: zero,
    });

    let total_lhs2 = b.expr_ident("total");
    let total_rhs = b.expr_ident("total");
    let one = b.expr_int("1");
    let add_sp = b.span();
    let add_expr = b.arena.alloc_expr(Expr {
        kind: ExprKind::Binary {
            op: BinaryOp::Add,
            lhs: total_rhs,
            rhs: one,
        },
        span: add_sp,
    });
    let stmt_reassign = b.stmt(StmtKind::Assign {
        target: total_lhs2,
        ty: None,
        value: add_expr,
    });

    let x_lhs = b.expr_ident("x");
    let five = b.expr_int("5");
    let stmt_inner_init = b.stmt(StmtKind::Assign {
        target: x_lhs,
        ty: None,
        value: five,
    });

    let stmt_brk = b.stmt(StmtKind::Break(None));
    let while_body = b.block(vec![stmt_reassign, stmt_inner_init, stmt_brk]);
    let cond_sp = b.span();
    let cond = b.arena.alloc_expr(Expr {
        kind: ExprKind::Literal(Literal::Bool(true)),
        span: cond_sp,
    });
    let stmt_while = b.stmt(StmtKind::While {
        cond,
        body: while_body,
    });

    let body = b.block(vec![stmt_init, stmt_while]);
    let fn_sym = b.sym("counter");
    let fn_sp = b.span();
    let fn_item = b.arena.alloc_item(Item {
        kind: ItemKind::Fn(FnDecl {
            vis: Visibility::Private,
            is_async: false,
            name: fn_sym,
            generics: vec![],
            self_param: None,
            params: vec![],
            ret_ty: None,
            raises_ty: None,
            body: Some(body),
            span: fn_sp,
        }),
        span: fn_sp,
    });

    let module = b.module(vec![fn_item]);
    let mut diags = DiagnosticBag::new();
    let resolved = resolve(&b.arena, &module, &mut diags);

    assert!(
        !diags.has_errors(),
        "unexpected errors: {:?}",
        diags.diagnostics()
    );

    let total_def = resolved
        .introduces_local(stmt_init)
        .expect("first assignment must introduce local");
    assert_eq!(resolved.def(total_def).kind, DefKind::Local);
    assert_eq!(resolved.def(total_def).name, "total");

    // Reassignment inside loop must NOT introduce a new local and must resolve to `total_def`.
    assert_eq!(resolved.introduces_local(stmt_reassign), None);
    assert_eq!(resolved.expr_resolutions[&total_lhs2], total_def);
    assert_eq!(resolved.expr_resolutions[&total_rhs], total_def);

    // Inner `x = 5` introduces a new local.
    let x_def = resolved
        .introduces_local(stmt_inner_init)
        .expect("inner new local must be introduced");
    assert_ne!(x_def, total_def);
}

#[test]
fn resolves_struct_enum_methods_patterns_try_with() {
    let mut b = TestBuilder::new();

    // struct Point: x: f64; def get_x(self) -> f64: return self.x
    let f64_ty1 = b.ty_named("f64");
    let f64_ty2 = b.ty_named("f64");
    let x_sym = b.sym("x");
    let field_sp = b.span();
    let self_param_sp = b.span();
    let self_expr_sp = b.span();
    let self_expr = b.arena.alloc_expr(Expr {
        kind: ExprKind::SelfExpr,
        span: self_expr_sp,
    });
    let field_access_sp = b.span();
    let self_x = b.arena.alloc_expr(Expr {
        kind: ExprKind::Field {
            object: self_expr,
            field: x_sym,
        },
        span: field_access_sp,
    });
    let ret_x = b.stmt(StmtKind::Return(Some(self_x)));
    let m_body = b.block(vec![ret_x]);
    let m_sym = b.sym("get_x");
    let m_sp = b.span();
    let pt_sym = b.sym("Point");
    let pt_sp = b.span();
    let pt_item = b.arena.alloc_item(Item {
        kind: ItemKind::Struct(StructDecl {
            vis: Visibility::Public,
            name: pt_sym,
            generics: vec![],
            protocols: vec![],
            fields: vec![FieldDecl {
                vis: Visibility::Public,
                name: x_sym,
                ty: Some(f64_ty1),
                default: None,
                span: field_sp,
            }],
            methods: vec![FnDecl {
                vis: Visibility::Public,
                is_async: false,
                name: m_sym,
                generics: vec![],
                self_param: Some(SelfParam {
                    span: self_param_sp,
                }),
                params: vec![],
                ret_ty: Some(f64_ty2),
                raises_ty: None,
                body: Some(m_body),
                span: m_sp,
            }],
            span: pt_sp,
        }),
        span: pt_sp,
    });

    // enum MathError: DivZero
    let err_sym = b.sym("MathError");
    let dz_sym = b.sym("DivZero");
    let var_sp = b.span();
    let enum_sp = b.span();
    let enum_item = b.arena.alloc_item(Item {
        kind: ItemKind::Enum(EnumDecl {
            vis: Visibility::Public,
            name: err_sym,
            generics: vec![],
            variants: vec![VariantDecl {
                name: dz_sym,
                fields: VariantFields::Unit,
                span: var_sp,
            }],
            methods: vec![],
            span: enum_sp,
        }),
        span: enum_sp,
    });

    // def test():
    //   try: raise MathError.DivZero
    //   except MathError as e: e
    //   with 1 as res: res
    let me_ident = b.expr_ident("MathError");
    let me_dz_sp = b.span();
    let me_dz = b.arena.alloc_expr(Expr {
        kind: ExprKind::Field {
            object: me_ident,
            field: dz_sym,
        },
        span: me_dz_sp,
    });
    let raise_stmt = b.stmt(StmtKind::Raise(me_dz));
    let try_body = b.block(vec![raise_stmt]);

    let exc_ty = b.ty_named("MathError");
    let e_sym = b.sym("e");
    let e_use = b.expr_ident("e");
    let exc_stmt = b.stmt(StmtKind::Expr(e_use));
    let exc_body = b.block(vec![exc_stmt]);
    let exc_sp = b.span();
    let try_stmt = b.stmt(StmtKind::Try {
        body: try_body,
        excepts: vec![ExceptClause {
            ty: Some(exc_ty),
            binding: Some(e_sym),
            body: exc_body,
            span: exc_sp,
        }],
        finally: None,
    });

    let one_e = b.expr_int("1");
    let res_sym = b.sym("res");
    let res_use = b.expr_ident("res");
    let with_stmt_inner = b.stmt(StmtKind::Expr(res_use));
    let with_body = b.block(vec![with_stmt_inner]);
    let with_item_sp = b.span();
    let with_stmt = b.stmt(StmtKind::With {
        items: vec![WithItem {
            expr: one_e,
            binding: Some(res_sym),
            span: with_item_sp,
        }],
        body: with_body,
    });

    let test_body = b.block(vec![try_stmt, with_stmt]);
    let test_sym = b.sym("test");
    let test_sp = b.span();
    let test_item = b.arena.alloc_item(Item {
        kind: ItemKind::Fn(FnDecl {
            vis: Visibility::Private,
            is_async: false,
            name: test_sym,
            generics: vec![],
            self_param: None,
            params: vec![],
            ret_ty: None,
            raises_ty: None,
            body: Some(test_body),
            span: test_sp,
        }),
        span: test_sp,
    });

    let module = b.module(vec![pt_item, enum_item, test_item]);
    let mut diags = DiagnosticBag::new();
    let resolved = resolve(&b.arena, &module, &mut diags);

    assert!(
        !diags.has_errors(),
        "unexpected errors: {:?}",
        diags.diagnostics()
    );
    assert_eq!(
        resolved.def(resolved.decl_defs[&field_sp]).kind,
        DefKind::Field
    );
    assert_eq!(
        resolved.def(resolved.decl_defs[&m_sp]).kind,
        DefKind::Method
    );
    assert_eq!(
        resolved.def(resolved.decl_defs[&self_param_sp]).kind,
        DefKind::SelfParam
    );
    assert_eq!(
        resolved.expr_resolutions[&self_expr],
        resolved.decl_defs[&self_param_sp]
    );
    assert_eq!(
        resolved.expr_resolutions[&me_dz],
        resolved.decl_defs[&var_sp]
    );
    assert_eq!(
        resolved.expr_resolutions[&e_use],
        resolved.decl_defs[&exc_sp]
    );
    assert_eq!(
        resolved.expr_resolutions[&res_use],
        resolved.decl_defs[&with_item_sp]
    );
}

#[test]
fn reports_undefined_duplicate_self_and_break_errors() {
    let mut b = TestBuilder::new();

    // def bad():
    //     missing
    //     self
    //     break
    //     continue
    let missing = b.expr_ident("missing");
    let s1 = b.stmt(StmtKind::Expr(missing));
    let self_sp = b.span();
    let self_e = b.arena.alloc_expr(Expr {
        kind: ExprKind::SelfExpr,
        span: self_sp,
    });
    let s2 = b.stmt(StmtKind::Expr(self_e));
    let s3 = b.stmt(StmtKind::Break(None));
    let s4 = b.stmt(StmtKind::Continue);
    let body = b.block(vec![s1, s2, s3, s4]);

    let bad_sym = b.sym("bad");
    let sp1 = b.span();
    let sp2 = b.span();
    let fn1 = b.arena.alloc_item(Item {
        kind: ItemKind::Fn(FnDecl {
            vis: Visibility::Private,
            is_async: false,
            name: bad_sym,
            generics: vec![],
            self_param: None,
            params: vec![],
            ret_ty: None,
            raises_ty: None,
            body: Some(body),
            span: sp1,
        }),
        span: sp1,
    });
    // Duplicate function name in same scope
    let empty_body = b.block(vec![]);
    let fn2 = b.arena.alloc_item(Item {
        kind: ItemKind::Fn(FnDecl {
            vis: Visibility::Private,
            is_async: false,
            name: bad_sym,
            generics: vec![],
            self_param: None,
            params: vec![],
            ret_ty: None,
            raises_ty: None,
            body: Some(empty_body),
            span: sp2,
        }),
        span: sp2,
    });

    let module = b.module(vec![fn1, fn2]);
    let mut diags = DiagnosticBag::new();
    let _resolved = resolve(&b.arena, &module, &mut diags);

    let diag_codes: Vec<_> = diags.diagnostics().iter().filter_map(|d| d.code).collect();
    assert!(
        diag_codes.contains(&codes::E0201),
        "expected duplicate def E0201: {diag_codes:?}"
    );
    assert!(
        diag_codes.contains(&codes::E0200),
        "expected unresolved / break E0200: {diag_codes:?}"
    );
    assert!(
        diag_codes.contains(&codes::E0204),
        "expected invalid self E0204: {diag_codes:?}"
    );
    assert_eq!(diags.error_count(), 5);
}

#[test]
fn resolves_impl_protocol_type_alias_const_import_and_or_patterns() {
    let mut b = TestBuilder::new();

    // import fs as files
    let fs_sym = b.sym("fs");
    let files_sym = b.sym("files");
    let imp_sp = b.span();
    let imp_item = b.arena.alloc_item(Item {
        kind: ItemKind::Import(ImportDecl {
            kind: ImportKind::Module {
                path: vec![fs_sym],
                alias: Some(files_sym),
            },
            span: imp_sp,
        }),
        span: imp_sp,
    });

    // type Num = i64
    let num_sym = b.sym("Num");
    let i64_ty = b.ty_named("i64");
    let ta_sp = b.span();
    let ta_item = b.arena.alloc_item(Item {
        kind: ItemKind::TypeAlias(TypeAliasDecl {
            vis: Visibility::Public,
            name: num_sym,
            generics: vec![],
            ty: i64_ty,
            span: ta_sp,
        }),
        span: ta_sp,
    });

    // protocol Show: def show(self) -> str
    let show_proto_sym = b.sym("Show");
    let show_m_sym = b.sym("show");
    let str_ty = b.ty_named("str");
    let proto_self_sp = b.span();
    let proto_m_sp = b.span();
    let proto_sp = b.span();
    let proto_item = b.arena.alloc_item(Item {
        kind: ItemKind::Protocol(ProtocolDecl {
            vis: Visibility::Public,
            name: show_proto_sym,
            generics: vec![],
            super_protocols: vec![],
            methods: vec![FnDecl {
                vis: Visibility::Public,
                is_async: false,
                name: show_m_sym,
                generics: vec![],
                self_param: Some(SelfParam {
                    span: proto_self_sp,
                }),
                params: vec![],
                ret_ty: Some(str_ty),
                raises_ty: None,
                body: None,
                span: proto_m_sp,
            }],
            span: proto_sp,
        }),
        span: proto_sp,
    });

    // struct Boxed: v: Num
    let boxed_sym = b.sym("Boxed");
    let v_sym = b.sym("v");
    let num_ref_ty = b.ty_named("Num");
    let f_sp = b.span();
    let s_sp = b.span();
    let struct_item = b.arena.alloc_item(Item {
        kind: ItemKind::Struct(StructDecl {
            vis: Visibility::Public,
            name: boxed_sym,
            generics: vec![],
            protocols: vec![],
            fields: vec![FieldDecl {
                vis: Visibility::Public,
                name: v_sym,
                ty: Some(num_ref_ty),
                default: None,
                span: f_sp,
            }],
            methods: vec![],
            span: s_sp,
        }),
        span: s_sp,
    });

    // impl Show for Boxed: def show(self) -> str: return "boxed"
    let impl_proto_ty = b.ty_named("Show");
    let impl_target_ty = b.ty_named("Boxed");
    let impl_ret_ty = b.ty_named("str");
    let impl_self_sp = b.span();
    let impl_m_sp = b.span();
    let s_lit = b.expr_str("boxed");
    let s_ret = b.stmt(StmtKind::Return(Some(s_lit)));
    let impl_body = b.block(vec![s_ret]);
    let impl_sp = b.span();
    let impl_item = b.arena.alloc_item(Item {
        kind: ItemKind::Impl(ImplDecl {
            generics: vec![],
            protocol: Some(impl_proto_ty),
            target: impl_target_ty,
            methods: vec![FnDecl {
                vis: Visibility::Public,
                is_async: false,
                name: show_m_sym,
                generics: vec![],
                self_param: Some(SelfParam { span: impl_self_sp }),
                params: vec![],
                ret_ty: Some(impl_ret_ty),
                raises_ty: None,
                body: Some(impl_body),
                span: impl_m_sp,
            }],
            span: impl_sp,
        }),
        span: impl_sp,
    });

    // def check_spawn_break():
    //     while true:
    //         spawn:
    //             break   <-- invalid break inside spawn!
    let brk_s = b.stmt(StmtKind::Break(None));
    let sp_body = b.block(vec![brk_s]);
    let sp_stmt = b.stmt(StmtKind::Spawn { body: sp_body });
    let w_body = b.block(vec![sp_stmt]);
    let t_sp = b.span();
    let t_e = b.arena.alloc_expr(Expr {
        kind: ExprKind::Literal(Literal::Bool(true)),
        span: t_sp,
    });
    let w_stmt = b.stmt(StmtKind::While {
        cond: t_e,
        body: w_body,
    });
    let fn_body = b.block(vec![w_stmt]);
    let fn_sym = b.sym("check_spawn_break");
    let fn_sp = b.span();
    let fn_item = b.arena.alloc_item(Item {
        kind: ItemKind::Fn(FnDecl {
            vis: Visibility::Private,
            is_async: false,
            name: fn_sym,
            generics: vec![],
            self_param: None,
            params: vec![],
            ret_ty: None,
            raises_ty: None,
            body: Some(fn_body),
            span: fn_sp,
        }),
        span: fn_sp,
    });

    let module = b.module(vec![
        imp_item,
        ta_item,
        proto_item,
        struct_item,
        impl_item,
        fn_item,
    ]);
    let mut diags = DiagnosticBag::new();
    let resolved = resolve(&b.arena, &module, &mut diags);

    // Only 1 error: `break` inside `spawn` even when enclosed in `while`.
    assert_eq!(diags.error_count(), 1, "diags: {:?}", diags.diagnostics());
    assert_eq!(
        resolved.def(resolved.item_defs[&imp_item]).kind,
        DefKind::Import
    );
    assert_eq!(
        resolved.def(resolved.item_defs[&ta_item]).kind,
        DefKind::TypeAlias
    );
    assert_eq!(
        resolved.def(resolved.item_defs[&proto_item]).kind,
        DefKind::Protocol
    );
    assert_eq!(
        resolved.type_resolutions[&num_ref_ty],
        resolved.item_defs[&ta_item]
    );
    let impl_m_def = resolved.decl_defs[&impl_m_sp];
    assert_eq!(resolved.def(impl_m_def).kind, DefKind::Method);
    assert_eq!(
        resolved.def(impl_m_def).parent,
        Some(resolved.item_defs[&struct_item])
    );
}

#[test]
fn resolves_dotted_module_import_root() {
    let mut b = TestBuilder::new();

    // import std.math
    // def main(): std.math.min(2, 5)
    let std_sym = b.sym("std");
    let math_sym = b.sym("math");
    let min_sym = b.sym("min");
    let imp_sp = b.span();
    let imp_item = b.arena.alloc_item(Item {
        kind: ItemKind::Import(ImportDecl {
            kind: ImportKind::Module {
                path: vec![std_sym, math_sym],
                alias: None,
            },
            span: imp_sp,
        }),
        span: imp_sp,
    });

    let std_e = b.expr_ident("std");
    let f1_sp = b.span();
    let std_math = b.arena.alloc_expr(Expr {
        kind: ExprKind::Field {
            object: std_e,
            field: math_sym,
        },
        span: f1_sp,
    });
    let f2_sp = b.span();
    let std_math_min = b.arena.alloc_expr(Expr {
        kind: ExprKind::Field {
            object: std_math,
            field: min_sym,
        },
        span: f2_sp,
    });
    let i2 = b.expr_int("2");
    let i5 = b.expr_int("5");
    let call_e = b.expr_call(std_math_min, vec![i2, i5]);
    let s = b.stmt(StmtKind::Expr(call_e));
    let main_body = b.block(vec![s]);
    let main_sym = b.sym("main");
    let main_sp = b.span();
    let main_item = b.arena.alloc_item(Item {
        kind: ItemKind::Fn(FnDecl {
            vis: Visibility::Private,
            is_async: false,
            name: main_sym,
            generics: vec![],
            self_param: None,
            params: vec![],
            ret_ty: None,
            raises_ty: None,
            body: Some(main_body),
            span: main_sp,
        }),
        span: main_sp,
    });

    let module = b.module(vec![imp_item, main_item]);
    let mut diags = DiagnosticBag::new();
    let resolved = resolve(&b.arena, &module, &mut diags);

    assert!(
        !diags.has_errors(),
        "unexpected errors: {:?}",
        diags.diagnostics()
    );
    let imp_def = resolved.item_defs[&imp_item];
    assert_eq!(resolved.expr_resolutions[&std_e], imp_def);
    assert_eq!(resolved.expr_resolutions[&std_math], imp_def);
    assert_eq!(resolved.expr_resolutions[&std_math_min], imp_def);
}
