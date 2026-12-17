//! Comprehensive independent unit tests for `bag-ownership` using `bag_bir::builder` and
//! `pretty_print`.

use bag_bir::builder::*;
use bag_bir::{
    pretty_print, BirBinOp, BirCallee, BirExpr, BirExprKind, BirLit, BirParam, BirPlace, BirStmt,
    BirStmtKind, BirType, BorrowMode, DeriveKind, LocalId, SmartPtrKind,
};
use bag_diag::{codes, DiagnosticBag, LintKind, Severity};
use bag_span::{FileId, Span};

use crate::{analyze, OwnershipConfig};

fn sp(start: u32, end: u32) -> Span {
    Span::new(FileId(0), start, end)
}

fn expr_method(receiver: BirExpr, name: &str, args: Vec<BirExpr>, ret_ty: BirType) -> BirExpr {
    BirExpr::new(
        BirExprKind::Call {
            callee: BirCallee::Method {
                receiver: Box::new(receiver),
                name: name.to_owned(),
            },
            type_args: Vec::new(),
            args,
        },
        ret_ty,
        Span::dummy(),
    )
}

#[test]
fn infers_local_mutability_precisely() {
    let mut mb = ModuleBuilder::new("mut_test", FileId(0));

    // Helper taking `&mut List<i32>` via `xs.push(1)`.
    let push_id = mb.next_fn_id();
    let mut push_fn = mb.start_fn("add_one", BirType::Unit);
    let p_xs = push_fn.add_param("xs", BirType::list(BirType::I32), BorrowMode::Owned);
    push_fn.stmt_expr(expr_method(
        expr_local(p_xs, BirType::list(BirType::I32)),
        "push",
        vec![expr_i32(1)],
        BirType::Unit,
    ));
    mb.push_fn(push_fn.build());

    let mut f = mb.start_fn("main", BirType::Unit);
    let ro = f.add_local("ro", BirType::I32, false);
    let reassigned = f.add_local("reassigned", BirType::I32, false);
    let aug = f.add_local("aug", BirType::I32, false);
    let vec_mut = f.add_local("vec_mut", BirType::list(BirType::I32), false);

    f.stmt_let(ro, expr_i32(10));
    f.stmt_let(reassigned, expr_i32(1));
    f.push_stmt(BirStmt::new(
        BirStmtKind::Assign {
            target: BirPlace::Local(reassigned),
            value: expr_i32(2),
        },
        sp(10, 20),
    ));
    f.stmt_let(aug, expr_i32(0));
    f.push_stmt(BirStmt::new(
        BirStmtKind::AugAssign {
            target: BirPlace::Local(aug),
            op: BirBinOp::Add,
            value: expr_i32(5),
        },
        sp(25, 35),
    ));
    f.stmt_let(
        vec_mut,
        BirExpr::new(
            BirExprKind::List(vec![expr_i32(1)]),
            BirType::list(BirType::I32),
            Span::dummy(),
        ),
    );
    f.stmt_expr(expr_call_fn(
        push_id,
        "add_one",
        vec![expr_local(vec_mut, BirType::list(BirType::I32))],
        BirType::Unit,
    ));
    f.stmt_expr(expr_call_builtin(
        "print",
        vec![expr_local(ro, BirType::I32)],
        BirType::Unit,
    ));
    mb.push_fn(f.build());

    let mut module = mb.build();
    let mut diags = DiagnosticBag::new();
    analyze(&mut module, &OwnershipConfig::default(), &mut diags);

    assert!(!diags.has_errors());
    assert_eq!(module.functions[0].params[0].borrow, BorrowMode::MutRef);
    let main_fn = &module.functions[1];
    assert!(!main_fn.local(ro).unwrap().is_mut);
    assert!(main_fn.local(reassigned).unwrap().is_mut);
    assert!(main_fn.local(aug).unwrap().is_mut);
    assert!(main_fn.local(vec_mut).unwrap().is_mut);

    let printed = pretty_print(&module);
    assert!(printed.contains("local _0/ro: i32;"));
    assert!(printed.contains("local mut _1/reassigned: i32;"));
    assert!(printed.contains("local mut _2/aug: i32;"));
    assert!(printed.contains("local mut _3/vec_mut: List<i32>;"));
    assert!(printed.contains("add_one(&mut (_3));"));
}

#[test]
fn interprocedural_borrow_mode_propagation() {
    let mut mb = ModuleBuilder::new("interproc", FileId(0));

    // Struct Point { x: f64 } with read-only `get_x(&self)` and mutating `scale(&mut self, k: f64)`
    let pt_id = mb.add_struct(
        "Point",
        true,
        vec![("x", BirType::F64, true)],
        vec![DeriveKind::Debug, DeriveKind::Clone, DeriveKind::PartialEq],
    );
    let pt_ty = BirType::Struct {
        id: pt_id,
        name: "Point".into(),
        type_args: vec![],
    };

    // Method 0: get_x(self) -> f64 (should infer &self)
    let get_x_id = mb.next_fn_id();
    let mut get_x = mb.start_fn("get_x", BirType::F64);
    let gx_self = get_x.add_param("self", pt_ty.clone(), BorrowMode::Owned);
    get_x.stmt_return(Some(BirExpr::new(
        BirExprKind::Field {
            base: Box::new(expr_local(gx_self, pt_ty.clone())),
            field: "x".into(),
        },
        BirType::F64,
        Span::dummy(),
    )));
    let mut get_x_fn = get_x.build();
    get_x_fn.params[0].is_self = true;
    mb.push_fn(get_x_fn);

    // Method 1: scale(self, k: f64) (should infer &mut self, owned k: f64)
    let scale_id = mb.next_fn_id();
    let mut scale = mb.start_fn("scale", BirType::Unit);
    let sc_self = scale.add_param("self", pt_ty.clone(), BorrowMode::Owned);
    let sc_k = scale.add_param("k", BirType::F64, BorrowMode::Owned);
    scale.push_stmt(BirStmt::new(
        BirStmtKind::AugAssign {
            target: BirPlace::Field {
                base: Box::new(BirPlace::Local(sc_self)),
                field: "x".into(),
            },
            op: BirBinOp::Mul,
            value: expr_local(sc_k, BirType::F64),
        },
        Span::dummy(),
    ));
    let mut scale_fn = scale.build();
    scale_fn.params[0].is_self = true;
    mb.push_fn(scale_fn);

    // Leaf 1: read_s(s: str) -> print(s)   [&str]
    let read_s_id = mb.next_fn_id();
    let mut read_s = mb.start_fn("read_s", BirType::Unit);
    let rs_p = read_s.add_param("s", BirType::Str, BorrowMode::Owned);
    read_s.stmt_expr(expr_call_builtin(
        "print",
        vec![expr_local(rs_p, BirType::Str)],
        BirType::Unit,
    ));
    mb.push_fn(read_s.build());

    // Wrapper 1: wrap_read(s: str) -> read_s(s)   [propagates &str!]
    let wrap_read_id = mb.next_fn_id();
    let mut wrap_read = mb.start_fn("wrap_read", BirType::Unit);
    let wr_p = wrap_read.add_param("s", BirType::Str, BorrowMode::Owned);
    wrap_read.stmt_expr(expr_call_fn(
        read_s_id,
        "read_s",
        vec![expr_local(wr_p, BirType::Str)],
        BirType::Unit,
    ));
    mb.push_fn(wrap_read.build());

    // Leaf 2: take_s(s: str) -> str { return s }   [Owned str]
    let take_s_id = mb.next_fn_id();
    let mut take_s = mb.start_fn("take_s", BirType::Str);
    let ts_p = take_s.add_param("s", BirType::Str, BorrowMode::Owned);
    take_s.stmt_return(Some(expr_local(ts_p, BirType::Str)));
    mb.push_fn(take_s.build());

    // Wrapper 2: wrap_take(s: str) -> str { return take_s(s) }  [propagates Owned!]
    let wrap_take_id = mb.next_fn_id();
    let mut wrap_take = mb.start_fn("wrap_take", BirType::Str);
    let wt_p = wrap_take.add_param("s", BirType::Str, BorrowMode::Owned);
    wrap_take.stmt_return(Some(expr_call_fn(
        take_s_id,
        "take_s",
        vec![expr_local(wt_p, BirType::Str)],
        BirType::Str,
    )));
    mb.push_fn(wrap_take.build());

    // Wrapper 3: bump_point(p: Point) { p.scale(2.0) }  [propagates &mut Point!]
    let bump_id = mb.next_fn_id();
    let mut bump = mb.start_fn("bump_point", BirType::Unit);
    let bp = bump.add_param("p", pt_ty.clone(), BorrowMode::Owned);
    bump.stmt_expr(expr_method(
        expr_local(bp, pt_ty.clone()),
        "scale",
        vec![BirExpr::new(
            BirExprKind::Lit(BirLit::Float(2.0)),
            BirType::F64,
            Span::dummy(),
        )],
        BirType::Unit,
    ));
    mb.push_fn(bump.build());

    // Caller main calling all three!
    let mut main_fn = mb.start_fn("main", BirType::Unit);
    let s = main_fn.add_local("s", BirType::Str, false);
    let p = main_fn.add_local("p", pt_ty.clone(), false);
    main_fn.stmt_let(s, expr_str("baguette"));
    main_fn.stmt_expr(expr_call_fn(
        wrap_read_id,
        "wrap_read",
        vec![expr_local(s, BirType::Str)],
        BirType::Unit,
    ));
    main_fn.stmt_expr(expr_call_fn(
        wrap_take_id,
        "wrap_take",
        vec![expr_local(s, BirType::Str)],
        BirType::Str,
    ));
    main_fn.stmt_let(
        p,
        BirExpr::new(
            BirExprKind::StructInit {
                struct_id: pt_id,
                name: "Point".into(),
                type_args: vec![],
                fields: vec![(
                    "x".into(),
                    BirExpr::new(
                        BirExprKind::Lit(BirLit::Float(3.0)),
                        BirType::F64,
                        Span::dummy(),
                    ),
                )],
            },
            pt_ty.clone(),
            Span::dummy(),
        ),
    );
    main_fn.stmt_expr(expr_call_fn(
        bump_id,
        "bump_point",
        vec![expr_local(p, pt_ty)],
        BirType::Unit,
    ));
    mb.push_fn(main_fn.build());

    let mut module = mb.build();
    module.structs[0].methods = vec![get_x_id, scale_id];

    let mut diags = DiagnosticBag::new();
    analyze(&mut module, &OwnershipConfig::default(), &mut diags);

    assert!(!diags.has_errors());
    assert_eq!(diags.lint_count(), 0); // zero clones!

    assert_eq!(
        module.function(get_x_id).unwrap().params[0].borrow,
        BorrowMode::SharedRef
    );
    assert_eq!(
        module.function(scale_id).unwrap().params[0].borrow,
        BorrowMode::MutRef
    );
    assert_eq!(
        module.function(scale_id).unwrap().params[1].borrow,
        BorrowMode::Owned
    );
    assert_eq!(
        module.function(read_s_id).unwrap().params[0].borrow,
        BorrowMode::SharedRef
    );
    assert_eq!(
        module.function(wrap_read_id).unwrap().params[0].borrow,
        BorrowMode::SharedRef
    );
    assert_eq!(
        module.function(take_s_id).unwrap().params[0].borrow,
        BorrowMode::Owned
    );
    assert_eq!(
        module.function(wrap_take_id).unwrap().params[0].borrow,
        BorrowMode::Owned
    );
    assert_eq!(
        module.function(bump_id).unwrap().params[0].borrow,
        BorrowMode::MutRef
    );

    let printed = pretty_print(&module);
    assert!(printed.contains("wrap_read(&(_0));"));
    assert!(printed.contains("wrap_take(move(_0));"));
    assert!(printed.contains("bump_point(&mut (_1));"));
}

#[test]
fn last_use_move_vs_post_move_auto_clone_and_strict_mode() {
    let build_module = |reuse_after: bool| {
        let mut mb = ModuleBuilder::new("clone_test", FileId(0));

        let consume_id = mb.next_fn_id();
        let mut consume = mb.start_fn("consume", BirType::Str);
        let cs = consume.add_param("s", BirType::Str, BorrowMode::Owned);
        consume.stmt_return(Some(expr_local(cs, BirType::Str)));
        mb.push_fn(consume.build());

        let mut main = mb.start_fn("main", BirType::Unit);
        let w = main.add_local("word", BirType::Str, false);
        main.stmt_let(w, expr_str("baguette"));
        main.stmt_expr(expr_call_fn(
            consume_id,
            "consume",
            vec![expr_local(w, BirType::Str)],
            BirType::Str,
        ));
        if reuse_after {
            main.stmt_expr(expr_call_builtin(
                "print",
                vec![expr_local(w, BirType::Str)],
                BirType::Unit,
            ));
        }
        mb.push_fn(main.build());
        mb.build()
    };

    // Case 1: Last-use move -> zero clones, zero lints.
    let mut m_move = build_module(false);
    let mut d_move = DiagnosticBag::new();
    analyze(&mut m_move, &OwnershipConfig::default(), &mut d_move);
    assert_eq!(d_move.len(), 0);
    assert!(pretty_print(&m_move).contains("consume(move(_0));"));

    // Case 2: Post-move reuse -> `Clone { implicit: true }` + `L0001` lint (non-error).
    let mut m_clone = build_module(true);
    let mut d_clone = DiagnosticBag::new();
    analyze(&mut m_clone, &OwnershipConfig::default(), &mut d_clone);
    assert!(!d_clone.has_errors());
    assert_eq!(d_clone.lint_count(), 1);
    assert_eq!(d_clone.diagnostics()[0].code, Some(codes::L0001));
    assert_eq!(d_clone.diagnostics()[0].lint, Some(LintKind::ImplicitClone));
    assert_eq!(d_clone.diagnostics()[0].severity, Severity::Lint);
    assert!(pretty_print(&m_clone).contains("consume(implicit_clone(_0));"));
    assert!(pretty_print(&m_clone).contains("@builtin::print(&(_0));"));

    // Case 3: `--strict` via `OwnershipConfig { strict: true }` promotes `L0001` to Error!
    let mut m_strict = build_module(true);
    let mut d_strict = DiagnosticBag::new();
    analyze(
        &mut m_strict,
        &OwnershipConfig { strict: true },
        &mut d_strict,
    );
    assert!(d_strict.has_errors());
    assert_eq!(d_strict.error_count(), 1);
    assert_eq!(d_strict.diagnostics()[0].code, Some(codes::L0001));
    assert_eq!(d_strict.diagnostics()[0].severity, Severity::Error);
}

#[test]
fn mutually_exclusive_if_branches_both_move_without_clone() {
    let mut mb = ModuleBuilder::new("branch_move", FileId(0));

    let take_id = mb.next_fn_id();
    let mut take = mb.start_fn("take", BirType::Str);
    let ts = take.add_param("s", BirType::Str, BorrowMode::Owned);
    take.stmt_return(Some(expr_local(ts, BirType::Str)));
    mb.push_fn(take.build());

    let mut f = mb.start_fn("choose", BirType::Unit);
    let flag = f.add_param("flag", BirType::Bool, BorrowMode::Owned);
    let s = f.add_local("s", BirType::Str, false);
    f.stmt_let(s, expr_str("croissant"));
    f.stmt_if(
        expr_local(flag, BirType::Bool),
        vec![BirStmt::new(
            BirStmtKind::Expr(expr_call_fn(
                take_id,
                "take",
                vec![expr_local(s, BirType::Str)],
                BirType::Str,
            )),
            Span::dummy(),
        )],
        vec![BirStmt::new(
            BirStmtKind::Expr(expr_call_fn(
                take_id,
                "take",
                vec![expr_local(s, BirType::Str)],
                BirType::Str,
            )),
            Span::dummy(),
        )],
    );
    mb.push_fn(f.build());

    let mut module = mb.build();
    let mut diags = DiagnosticBag::new();
    analyze(&mut module, &OwnershipConfig { strict: true }, &mut diags);

    assert!(!diags.has_errors());
    assert_eq!(diags.lint_count(), 0);
    let printed = pretty_print(&module);
    assert_eq!(printed.matches("take(move(_1));").count(), 2);
}

#[test]
fn loop_outer_local_auto_clones_while_loop_inner_moves() {
    let mut mb = ModuleBuilder::new("loop_clone", FileId(0));

    let take_id = mb.next_fn_id();
    let mut take = mb.start_fn("take", BirType::Str);
    let ts = take.add_param("s", BirType::Str, BorrowMode::Owned);
    take.stmt_return(Some(expr_local(ts, BirType::Str)));
    mb.push_fn(take.build());

    let mut main = mb.start_fn("main", BirType::Unit);
    let outer = main.add_local("outer", BirType::Str, false);
    let inner = main.add_local("inner", BirType::Str, false);
    let cond = main.add_param("cond", BirType::Bool, BorrowMode::Owned);
    main.stmt_let(outer, expr_str("outside"));
    main.push_stmt(BirStmt::new(
        BirStmtKind::While {
            cond: expr_local(cond, BirType::Bool),
            body: vec![
                BirStmt::new(
                    BirStmtKind::Let {
                        local: inner,
                        value: expr_str("fresh_each_iter"),
                    },
                    Span::dummy(),
                ),
                BirStmt::new(
                    BirStmtKind::Expr(expr_call_fn(
                        take_id,
                        "take",
                        vec![expr_local(outer, BirType::Str)],
                        BirType::Str,
                    )),
                    sp(30, 42),
                ),
                BirStmt::new(
                    BirStmtKind::Expr(expr_call_fn(
                        take_id,
                        "take",
                        vec![expr_local(inner, BirType::Str)],
                        BirType::Str,
                    )),
                    sp(45, 57),
                ),
            ],
        },
        Span::dummy(),
    ));
    mb.push_fn(main.build());

    let mut module = mb.build();
    let mut diags = DiagnosticBag::new();
    analyze(&mut module, &OwnershipConfig::default(), &mut diags);

    // Exactly 1 implicit clone (`outer`), while `inner` moves cleanly!
    assert_eq!(diags.lint_count(), 1);
    assert_eq!(diags.diagnostics()[0].code, Some(codes::L0001));
    let printed = pretty_print(&module);
    assert!(printed.contains("take(implicit_clone(_0));"));
    assert!(printed.contains("take(move(_1));"));
}

#[test]
fn simultaneous_conflicting_borrows_hoist_implicit_clone() {
    let mut mb = ModuleBuilder::new("conflict", FileId(0));

    // def extend_from(dst: List<i32>, src: List<i32>): dst.push(src.len())
    // -> infers `dst: &mut List<i32>`, `src: &List<i32>`
    let ext_id = mb.next_fn_id();
    let mut ext = mb.start_fn("extend_from", BirType::Unit);
    let dst = ext.add_param("dst", BirType::list(BirType::I32), BorrowMode::Owned);
    let src = ext.add_param("src", BirType::list(BirType::I32), BorrowMode::Owned);
    let src_len = expr_method(
        expr_local(src, BirType::list(BirType::I32)),
        "len",
        vec![],
        BirType::I32,
    );
    ext.stmt_expr(expr_method(
        expr_local(dst, BirType::list(BirType::I32)),
        "push",
        vec![src_len],
        BirType::Unit,
    ));
    mb.push_fn(ext.build());

    // def main(): xs = [1, 2]; extend_from(xs, xs)
    let mut main = mb.start_fn("main", BirType::Unit);
    let xs = main.add_local("xs", BirType::list(BirType::I32), false);
    main.stmt_let(
        xs,
        BirExpr::new(
            BirExprKind::List(vec![expr_i32(1), expr_i32(2)]),
            BirType::list(BirType::I32),
            Span::dummy(),
        ),
    );
    main.stmt_expr(expr_call_fn(
        ext_id,
        "extend_from",
        vec![
            expr_local(xs, BirType::list(BirType::I32)),
            expr_local(xs, BirType::list(BirType::I32)),
        ],
        BirType::Unit,
    ));
    mb.push_fn(main.build());

    let mut module = mb.build();
    let mut diags = DiagnosticBag::new();
    analyze(&mut module, &OwnershipConfig::default(), &mut diags);

    assert_eq!(
        module.function(ext_id).unwrap().params[0].borrow,
        BorrowMode::MutRef
    );
    assert_eq!(
        module.function(ext_id).unwrap().params[1].borrow,
        BorrowMode::SharedRef
    );
    assert_eq!(diags.lint_count(), 1);
    assert_eq!(diags.diagnostics()[0].code, Some(codes::L0001));

    let printed = pretty_print(&module);
    assert!(printed.contains("let _1 = implicit_clone(_0);"));
    assert!(printed.contains("extend_from(&mut (_0), &(_1));"));
}

#[test]
fn for_loop_borrows_when_live_after_and_moves_on_last_use() {
    let mut mb = ModuleBuilder::new("for_test", FileId(0));

    let mut main = mb.start_fn("main", BirType::Unit);
    let xs = main.add_local("xs", BirType::list(BirType::I32), false);
    let ys = main.add_local("ys", BirType::list(BirType::I32), false);
    let x = main.add_local("x", BirType::I32, false);
    let y = main.add_local("y", BirType::I32, false);

    main.stmt_let(
        xs,
        BirExpr::new(
            BirExprKind::List(vec![expr_i32(1)]),
            BirType::list(BirType::I32),
            Span::dummy(),
        ),
    );
    main.stmt_let(
        ys,
        BirExpr::new(
            BirExprKind::List(vec![expr_i32(2)]),
            BirType::list(BirType::I32),
            Span::dummy(),
        ),
    );
    // `xs` is used AFTER the loop -> must borrow (`SharedRef`)!
    main.push_stmt(BirStmt::new(
        BirStmtKind::For {
            binding: x,
            iter: expr_local(xs, BirType::list(BirType::I32)),
            by_ref: BorrowMode::Owned,
            body: vec![BirStmt::new(
                BirStmtKind::Expr(expr_call_builtin(
                    "print",
                    vec![expr_local(x, BirType::I32)],
                    BirType::Unit,
                )),
                Span::dummy(),
            )],
        },
        Span::dummy(),
    ));
    main.stmt_expr(expr_call_builtin(
        "print",
        vec![expr_local(xs, BirType::list(BirType::I32))],
        BirType::Unit,
    ));
    // `ys` is NOT used after the loop -> must move (`Owned`)!
    main.push_stmt(BirStmt::new(
        BirStmtKind::For {
            binding: y,
            iter: expr_local(ys, BirType::list(BirType::I32)),
            by_ref: BorrowMode::Owned,
            body: vec![BirStmt::new(
                BirStmtKind::Expr(expr_call_builtin(
                    "print",
                    vec![expr_local(y, BirType::I32)],
                    BirType::Unit,
                )),
                Span::dummy(),
            )],
        },
        Span::dummy(),
    ));
    mb.push_fn(main.build());

    let mut module = mb.build();
    let mut diags = DiagnosticBag::new();
    analyze(&mut module, &OwnershipConfig::default(), &mut diags);

    assert_eq!(diags.len(), 0);
    let body = &module.functions[0].body;
    // `by_ref = SharedRef` with bare `Local(xs)` (no double-borrow `BirExprKind::Borrow` per #29)
    assert!(matches!(
        &body[2].kind,
        BirStmtKind::For {
            by_ref: BorrowMode::SharedRef,
            iter,
            ..
        } if matches!(iter.kind, BirExprKind::Local(l) if l == xs)
    ));
    assert!(matches!(
        &body[4].kind,
        BirStmtKind::For {
            by_ref: BorrowMode::Owned,
            iter,
            ..
        } if matches!(iter.kind, BirExprKind::Move(_))
    ));
}

#[test]
fn recursive_struct_inserts_box_and_l0002_while_explicit_box_has_no_lint() {
    // 1. Implicit recursive `struct Node { value: i32, next: Node? }` -> Option<Box<Node>> + L0002.
    let mut mb = ModuleBuilder::new("rec_box", FileId(0));
    let node_ty = BirType::Struct {
        id: bag_bir::StructId(0),
        name: "Node".into(),
        type_args: vec![],
    };
    let node_id = mb.add_struct(
        "Node",
        true,
        vec![
            ("value", BirType::I32, true),
            ("next", BirType::option(node_ty.clone()), true),
        ],
        vec![
            DeriveKind::Debug,
            DeriveKind::Clone,
            DeriveKind::PartialEq,
            DeriveKind::Eq,
            DeriveKind::Hash,
            DeriveKind::Default,
        ],
    );

    let mut main = mb.start_fn("main", BirType::Unit);
    let leaf = main.add_local("leaf", node_ty.clone(), false);
    let head = main.add_local("head", node_ty.clone(), false);
    main.stmt_let(
        leaf,
        BirExpr::new(
            BirExprKind::StructInit {
                struct_id: node_id,
                name: "Node".into(),
                type_args: vec![],
                fields: vec![
                    ("value".into(), expr_i32(2)),
                    (
                        "next".into(),
                        BirExpr::new(
                            BirExprKind::Lit(BirLit::None),
                            BirType::option(node_ty.clone()),
                            Span::dummy(),
                        ),
                    ),
                ],
            },
            node_ty.clone(),
            Span::dummy(),
        ),
    );
    main.stmt_let(
        head,
        BirExpr::new(
            BirExprKind::StructInit {
                struct_id: node_id,
                name: "Node".into(),
                type_args: vec![],
                fields: vec![
                    ("value".into(), expr_i32(1)),
                    (
                        "next".into(),
                        BirExpr::new(
                            BirExprKind::Some(Box::new(expr_local(leaf, node_ty.clone()))),
                            BirType::option(node_ty.clone()),
                            Span::dummy(),
                        ),
                    ),
                ],
            },
            node_ty.clone(),
            Span::dummy(),
        ),
    );
    main.stmt_expr(expr_call_builtin(
        "print",
        vec![BirExpr::new(
            BirExprKind::Field {
                base: Box::new(expr_local(head, node_ty.clone())),
                field: "value".into(),
            },
            BirType::I32,
            Span::dummy(),
        )],
        BirType::Unit,
    ));
    mb.push_fn(main.build());

    let mut module = mb.build();
    let mut diags = DiagnosticBag::new();
    analyze(&mut module, &OwnershipConfig::default(), &mut diags);

    assert!(!diags.has_errors());
    assert_eq!(diags.lint_count(), 1);
    assert_eq!(diags.diagnostics()[0].code, Some(codes::L0002));
    assert_eq!(diags.diagnostics()[0].lint, Some(LintKind::ImplicitPointer));
    assert_eq!(module.structs[0].fields[1].ptr, SmartPtrKind::Box);
    assert_eq!(
        module.structs[0].fields[1].ty,
        BirType::option(BirType::smart_ptr(SmartPtrKind::Box, node_ty.clone()))
    );
    let printed = pretty_print(&module);
    assert!(printed.contains("next: Box<Node>?,"));
    assert!(printed.contains("Some(implicit_wrap<Box>(move(_0)))"));

    // 2. Explicit `box[Node]` already on field -> ZERO L0002 lints!
    let mut mb2 = ModuleBuilder::new("explicit_box", FileId(0));
    mb2.add_struct(
        "ExplicitNode",
        true,
        vec![
            ("value", BirType::I32, true),
            (
                "next",
                BirType::option(BirType::smart_ptr(
                    SmartPtrKind::Box,
                    BirType::Struct {
                        id: bag_bir::StructId(0),
                        name: "ExplicitNode".into(),
                        type_args: vec![],
                    },
                )),
                true,
            ),
        ],
        vec![DeriveKind::Debug, DeriveKind::Clone],
    );
    let mut m2 = mb2.build();
    let mut d2 = DiagnosticBag::new();
    analyze(&mut m2, &OwnershipConfig { strict: true }, &mut d2);
    assert!(!d2.has_errors());
    assert_eq!(d2.lint_count(), 0);
}

#[test]
fn single_thread_multi_owner_inserts_rc_and_rcrefcell() {
    // Part 1: Read-only DAG (`d = Data(42); h1 = Holder(d); h2 = Holder(d)`) -> Rc + L0002.
    let build_dag = |mutate_d: bool| {
        let mut mb = ModuleBuilder::new("dag", FileId(0));
        let data_id = mb.add_struct(
            "Data",
            true,
            vec![("val", BirType::I32, true)],
            vec![
                DeriveKind::Debug,
                DeriveKind::Clone,
                DeriveKind::PartialEq,
                DeriveKind::Eq,
                DeriveKind::Hash,
            ],
        );
        let data_ty = BirType::Struct {
            id: data_id,
            name: "Data".into(),
            type_args: vec![],
        };
        let holder_id = mb.add_struct(
            "Holder",
            true,
            vec![("item", data_ty.clone(), true)],
            vec![
                DeriveKind::Debug,
                DeriveKind::Clone,
                DeriveKind::PartialEq,
                DeriveKind::Eq,
                DeriveKind::Hash,
            ],
        );
        let holder_ty = BirType::Struct {
            id: holder_id,
            name: "Holder".into(),
            type_args: vec![],
        };

        let mut main = mb.start_fn("main", BirType::Unit);
        let d = main.add_local("d", data_ty.clone(), false);
        let h1 = main.add_local("h1", holder_ty.clone(), false);
        let h2 = main.add_local("h2", holder_ty.clone(), false);
        main.stmt_let(
            d,
            BirExpr::new(
                BirExprKind::StructInit {
                    struct_id: data_id,
                    name: "Data".into(),
                    type_args: vec![],
                    fields: vec![("val".into(), expr_i32(42))],
                },
                data_ty.clone(),
                Span::dummy(),
            ),
        );
        main.stmt_let(
            h1,
            BirExpr::new(
                BirExprKind::StructInit {
                    struct_id: holder_id,
                    name: "Holder".into(),
                    type_args: vec![],
                    fields: vec![("item".into(), expr_local(d, data_ty.clone()))],
                },
                holder_ty.clone(),
                Span::dummy(),
            ),
        );
        main.stmt_let(
            h2,
            BirExpr::new(
                BirExprKind::StructInit {
                    struct_id: holder_id,
                    name: "Holder".into(),
                    type_args: vec![],
                    fields: vec![("item".into(), expr_local(d, data_ty.clone()))],
                },
                holder_ty,
                Span::dummy(),
            ),
        );
        if mutate_d {
            main.push_stmt(BirStmt::new(
                BirStmtKind::Assign {
                    target: BirPlace::Field {
                        base: Box::new(BirPlace::Local(d)),
                        field: "val".into(),
                    },
                    value: expr_i32(99),
                },
                Span::dummy(),
            ));
        }
        mb.push_fn(main.build());
        mb.build()
    };

    // Read-only DAG -> Rc + L0002 (and NO L0001 because Rc::clone is cheap handle clone!).
    let mut m_ro = build_dag(false);
    let mut d_ro = DiagnosticBag::new();
    analyze(&mut m_ro, &OwnershipConfig::default(), &mut d_ro);
    assert_eq!(d_ro.lint_count(), 1);
    assert_eq!(d_ro.diagnostics()[0].code, Some(codes::L0002));
    assert_eq!(
        m_ro.functions[0].local(LocalId(0)).unwrap().ptr,
        SmartPtrKind::Rc
    );
    assert_eq!(m_ro.structs[1].fields[0].ptr, SmartPtrKind::Rc);
    assert!(m_ro.structs[1].derives.contains(&DeriveKind::Hash));

    // Mutated DAG -> RcRefCell + L0002, and Hash pruned from Holder derives!
    let mut m_mut = build_dag(true);
    let mut d_mut = DiagnosticBag::new();
    analyze(&mut m_mut, &OwnershipConfig::default(), &mut d_mut);
    assert_eq!(d_mut.lint_count(), 1);
    assert_eq!(d_mut.diagnostics()[0].code, Some(codes::L0002));
    assert_eq!(
        m_mut.functions[0].local(LocalId(0)).unwrap().ptr,
        SmartPtrKind::RcRefCell
    );
    assert_eq!(m_mut.structs[1].fields[0].ptr, SmartPtrKind::RcRefCell);
    assert!(!m_mut.structs[1].derives.contains(&DeriveKind::Hash));
}

#[test]
fn spawn_shared_captures_select_arc_arcmutex_arcrwlock_or_move() {
    // 1. Read-only List captured by spawn and read after -> Arc + L0002 (no L0001).
    let mut mb1 = ModuleBuilder::new("spawn_arc", FileId(0));
    let mut f1 = mb1.start_fn("main", BirType::Unit);
    let data = f1.add_local("data", BirType::list(BirType::I32), false);
    f1.stmt_let(
        data,
        BirExpr::new(
            BirExprKind::List(vec![expr_i32(1), expr_i32(2)]),
            BirType::list(BirType::I32),
            Span::dummy(),
        ),
    );
    f1.push_stmt(BirStmt::new(
        BirStmtKind::Spawn {
            body: vec![BirStmt::new(
                BirStmtKind::Expr(expr_call_builtin(
                    "print",
                    vec![expr_local(data, BirType::list(BirType::I32))],
                    BirType::Unit,
                )),
                Span::dummy(),
            )],
            captured: vec![data],
        },
        Span::dummy(),
    ));
    f1.stmt_expr(expr_call_builtin(
        "print",
        vec![expr_local(data, BirType::list(BirType::I32))],
        BirType::Unit,
    ));
    mb1.push_fn(f1.build());

    let mut m1 = mb1.build();
    let mut d1 = DiagnosticBag::new();
    analyze(&mut m1, &OwnershipConfig::default(), &mut d1);
    assert_eq!(d1.lint_count(), 1);
    assert_eq!(d1.diagnostics()[0].code, Some(codes::L0002));
    assert_eq!(m1.functions[0].local(data).unwrap().ptr, SmartPtrKind::Arc);
    assert!(pretty_print(&m1).contains("implicit_wrap<Arc>"));
    assert!(pretty_print(&m1).contains("unwrap<Arc>(_0)"));

    // 2. Counter mutated inside spawn and read after -> ArcMutex + L0002 + interior mutability (is_mut == false).
    let mut mb2 = ModuleBuilder::new("spawn_mutex", FileId(0));
    let mut f2 = mb2.start_fn("main", BirType::Unit);
    let counter = f2.add_local("counter", BirType::I32, false);
    f2.stmt_let(counter, expr_i32(0));
    f2.push_stmt(BirStmt::new(
        BirStmtKind::Spawn {
            body: vec![BirStmt::new(
                BirStmtKind::AugAssign {
                    target: BirPlace::Local(counter),
                    op: BirBinOp::Add,
                    value: expr_i32(1),
                },
                Span::dummy(),
            )],
            captured: vec![counter],
        },
        Span::dummy(),
    ));
    f2.stmt_expr(expr_call_builtin(
        "print",
        vec![expr_local(counter, BirType::I32)],
        BirType::Unit,
    ));
    mb2.push_fn(f2.build());

    let mut m2 = mb2.build();
    let mut d2 = DiagnosticBag::new();
    analyze(&mut m2, &OwnershipConfig::default(), &mut d2);
    assert_eq!(d2.lint_count(), 1);
    assert_eq!(d2.diagnostics()[0].code, Some(codes::L0002));
    assert_eq!(
        m2.functions[0].local(counter).unwrap().ptr,
        SmartPtrKind::ArcMutex
    );
    assert!(!m2.functions[0].local(counter).unwrap().is_mut);
    assert!(pretty_print(&m2).contains("implicit_wrap<Arc<Mutex>>(0)"));

    // 3. Read-heavy mutated shared config across spawns (1 write, 4 reads) -> ArcRwLock + L0002.
    let mut mb3 = ModuleBuilder::new("spawn_rwlock", FileId(0));
    let mut f3 = mb3.start_fn("main", BirType::Unit);
    let cfg = f3.add_local("cfg", BirType::list(BirType::I32), false);
    f3.stmt_let(
        cfg,
        BirExpr::new(
            BirExprKind::List(vec![expr_i32(7)]),
            BirType::list(BirType::I32),
            Span::dummy(),
        ),
    );
    f3.push_stmt(BirStmt::new(
        BirStmtKind::Spawn {
            body: vec![BirStmt::new(
                BirStmtKind::Expr(expr_method(
                    expr_local(cfg, BirType::list(BirType::I32)),
                    "push",
                    vec![expr_i32(8)],
                    BirType::Unit,
                )),
                Span::dummy(),
            )],
            captured: vec![cfg],
        },
        Span::dummy(),
    ));
    for _ in 0..4 {
        f3.push_stmt(BirStmt::new(
            BirStmtKind::Spawn {
                body: vec![BirStmt::new(
                    BirStmtKind::Expr(expr_call_builtin(
                        "print",
                        vec![expr_local(cfg, BirType::list(BirType::I32))],
                        BirType::Unit,
                    )),
                    Span::dummy(),
                )],
                captured: vec![cfg],
            },
            Span::dummy(),
        ));
    }
    mb3.push_fn(f3.build());

    let mut m3 = mb3.build();
    let mut d3 = DiagnosticBag::new();
    analyze(&mut m3, &OwnershipConfig::default(), &mut d3);
    assert_eq!(d3.lint_count(), 1);
    assert_eq!(d3.diagnostics()[0].code, Some(codes::L0002));
    assert_eq!(
        m3.functions[0].local(cfg).unwrap().ptr,
        SmartPtrKind::ArcRwLock
    );

    // 4. Explicit `shared[List<i32>]` captured by spawn -> upgrades to Arc with ZERO L0002!
    let mut mb4 = ModuleBuilder::new("explicit_shared_spawn", FileId(0));
    let mut f4 = mb4.start_fn("main", BirType::Unit);
    let sh = f4.add_local(
        "sh",
        BirType::smart_ptr(SmartPtrKind::Rc, BirType::list(BirType::I32)),
        false,
    );
    f4.stmt_let(
        sh,
        BirExpr::new(
            BirExprKind::WrapPtr {
                kind: SmartPtrKind::Rc,
                expr: Box::new(BirExpr::new(
                    BirExprKind::List(vec![expr_i32(1)]),
                    BirType::list(BirType::I32),
                    Span::dummy(),
                )),
                implicit: false,
            },
            BirType::smart_ptr(SmartPtrKind::Rc, BirType::list(BirType::I32)),
            Span::dummy(),
        ),
    );
    f4.push_stmt(BirStmt::new(
        BirStmtKind::Spawn {
            body: vec![BirStmt::new(
                BirStmtKind::Expr(expr_call_builtin(
                    "print",
                    vec![expr_local(
                        sh,
                        BirType::smart_ptr(SmartPtrKind::Rc, BirType::list(BirType::I32)),
                    )],
                    BirType::Unit,
                )),
                Span::dummy(),
            )],
            captured: vec![sh],
        },
        Span::dummy(),
    ));
    mb4.push_fn(f4.build());

    let mut m4 = mb4.build();
    let mut d4 = DiagnosticBag::new();
    analyze(&mut m4, &OwnershipConfig { strict: true }, &mut d4);
    assert!(!d4.has_errors());
    assert_eq!(d4.lint_count(), 0);
    assert_eq!(m4.functions[0].local(sh).unwrap().ptr, SmartPtrKind::Arc);
}

#[test]
fn rejects_stored_borrowed_references_in_structs_with_e0307() {
    let mut mb = ModuleBuilder::new("stored_ref", FileId(0));
    mb.add_struct(
        "BadRef",
        true,
        vec![(
            "r",
            BirType::borrowed(BorrowMode::SharedRef, BirType::Str),
            true,
        )],
        vec![],
    );
    let mut module = mb.build();
    module.structs[0].fields[0].span = sp(12, 20);

    let mut diags = DiagnosticBag::new();
    analyze(&mut module, &OwnershipConfig::default(), &mut diags);

    assert!(diags.has_errors());
    assert_eq!(diags.diagnostics()[0].code, Some(codes::E0307));
    assert_eq!(diags.diagnostics()[0].labels[0].span, sp(12, 20));
    let _ = BirParam {
        local: LocalId(0),
        name: String::new(),
        ty: BirType::Unit,
        borrow: BorrowMode::Owned,
        is_self: false,
        span: Span::dummy(),
    };
}

#[test]
fn recursive_enum_and_mutual_struct_recursion_insert_box_and_strict_l0002() {
    // 1. Recursive enum `enum IntList { Nil, Cons(head: i32, tail: IntList) }`
    let mut mb = ModuleBuilder::new("rec_enum", FileId(0));
    let list_ty = BirType::Enum {
        id: bag_bir::EnumId(0),
        name: "IntList".into(),
        type_args: vec![],
    };
    let list_id = mb.add_enum(
        "IntList",
        true,
        vec![
            ("Nil", vec![]),
            (
                "Cons",
                vec![("head", BirType::I32), ("tail", list_ty.clone())],
            ),
        ],
        vec![
            DeriveKind::Debug,
            DeriveKind::Clone,
            DeriveKind::PartialEq,
            DeriveKind::Eq,
        ],
    );

    let mut main = mb.start_fn("main", BirType::Unit);
    let nil = main.add_local("nil", list_ty.clone(), false);
    let xs = main.add_local("xs", list_ty.clone(), false);
    main.stmt_let(
        nil,
        BirExpr::new(
            BirExprKind::EnumInit {
                enum_id: list_id,
                enum_name: "IntList".into(),
                variant: "Nil".into(),
                type_args: vec![],
                fields: vec![],
            },
            list_ty.clone(),
            Span::dummy(),
        ),
    );
    main.stmt_let(
        xs,
        BirExpr::new(
            BirExprKind::EnumInit {
                enum_id: list_id,
                enum_name: "IntList".into(),
                variant: "Cons".into(),
                type_args: vec![],
                fields: vec![
                    (Some("head".into()), expr_i32(1)),
                    (Some("tail".into()), expr_local(nil, list_ty.clone())),
                ],
            },
            list_ty.clone(),
            Span::dummy(),
        ),
    );
    mb.push_fn(main.build());

    let mut m = mb.build();
    let mut diags = DiagnosticBag::new();
    analyze(&mut m, &OwnershipConfig { strict: true }, &mut diags);

    // Under `--strict`, `L0002` is promoted to a hard error!
    assert!(diags.has_errors());
    assert_eq!(diags.diagnostics()[0].code, Some(codes::L0002));
    assert_eq!(diags.diagnostics()[0].severity, Severity::Error);
    assert_eq!(m.enums[0].variants[1].fields[1].ptr, SmartPtrKind::Box);
    assert_eq!(
        m.enums[0].variants[1].fields[1].ty,
        BirType::smart_ptr(SmartPtrKind::Box, list_ty)
    );
    assert!(pretty_print(&m).contains("implicit_wrap<Box>(move(_0))"));

    // 2. Mutual recursion `struct A { b: B? }` <-> `struct B { a: A? }`
    let mut mb2 = ModuleBuilder::new("mutual_rec", FileId(0));
    let a_ty = BirType::Struct {
        id: bag_bir::StructId(0),
        name: "A".into(),
        type_args: vec![],
    };
    let b_ty = BirType::Struct {
        id: bag_bir::StructId(1),
        name: "B".into(),
        type_args: vec![],
    };
    mb2.add_struct(
        "A",
        true,
        vec![("b", BirType::option(b_ty), true)],
        vec![DeriveKind::Debug],
    );
    mb2.add_struct(
        "B",
        true,
        vec![("a", BirType::option(a_ty), true)],
        vec![DeriveKind::Debug],
    );

    let mut m2 = mb2.build();
    let mut d2 = DiagnosticBag::new();
    analyze(&mut m2, &OwnershipConfig::default(), &mut d2);
    assert_eq!(d2.lint_count(), 1);
    assert_eq!(d2.diagnostics()[0].code, Some(codes::L0002));
    assert!(
        m2.structs[0].fields[0].ptr == SmartPtrKind::Box
            || m2.structs[1].fields[0].ptr == SmartPtrKind::Box
    );
}

#[test]
fn explicit_shared_mutated_upgrades_to_rcrefcell_without_l0002() {
    let mut mb = ModuleBuilder::new("explicit_shared_mut", FileId(0));
    let mut f = mb.start_fn("main", BirType::Unit);
    let rc_list_ty = BirType::smart_ptr(SmartPtrKind::Rc, BirType::list(BirType::I32));
    let sh = f.add_local("sh", rc_list_ty.clone(), false);
    f.stmt_let(
        sh,
        BirExpr::new(
            BirExprKind::WrapPtr {
                kind: SmartPtrKind::Rc,
                expr: Box::new(BirExpr::new(
                    BirExprKind::List(vec![expr_i32(1)]),
                    BirType::list(BirType::I32),
                    Span::dummy(),
                )),
                implicit: false,
            },
            rc_list_ty.clone(),
            Span::dummy(),
        ),
    );
    f.stmt_expr(expr_method(
        expr_local(sh, rc_list_ty),
        "push",
        vec![expr_i32(2)],
        BirType::Unit,
    ));
    mb.push_fn(f.build());

    let mut module = mb.build();
    let mut diags = DiagnosticBag::new();
    analyze(&mut module, &OwnershipConfig { strict: true }, &mut diags);

    assert!(!diags.has_errors());
    assert_eq!(diags.lint_count(), 0);
    assert_eq!(
        module.functions[0].local(sh).unwrap().ptr,
        SmartPtrKind::RcRefCell
    );
    assert!(pretty_print(&module).contains("wrap<Rc<RefCell>>"));
    assert!(pretty_print(&module).contains("unwrap_mut<Rc<RefCell>>(_0).push(2)"));
}

#[test]
fn spawn_single_move_and_copy_read_only_emit_no_arc_and_no_lint() {
    let mut mb = ModuleBuilder::new("spawn_minimal", FileId(0));
    let mut f = mb.start_fn("main", BirType::Unit);
    let n = f.add_local("n", BirType::I32, false);
    let msg = f.add_local("msg", BirType::Str, false);
    f.stmt_let(n, expr_i32(42));
    f.stmt_let(msg, expr_str("moved_once"));
    f.push_stmt(BirStmt::new(
        BirStmtKind::Spawn {
            body: vec![
                BirStmt::new(
                    BirStmtKind::Expr(expr_call_builtin(
                        "print",
                        vec![expr_local(n, BirType::I32)],
                        BirType::Unit,
                    )),
                    Span::dummy(),
                ),
                BirStmt::new(
                    BirStmtKind::Expr(expr_call_builtin(
                        "print",
                        vec![expr_local(msg, BirType::Str)],
                        BirType::Unit,
                    )),
                    Span::dummy(),
                ),
            ],
            captured: vec![n, msg],
        },
        Span::dummy(),
    ));
    // `n` (Copy) read after spawn -> still NO Arc!
    // `msg` (non-Copy) NOT read after spawn -> moved cleanly, NO Arc!
    f.stmt_expr(expr_call_builtin(
        "print",
        vec![expr_local(n, BirType::I32)],
        BirType::Unit,
    ));
    mb.push_fn(f.build());

    let mut module = mb.build();
    let mut diags = DiagnosticBag::new();
    analyze(&mut module, &OwnershipConfig { strict: true }, &mut diags);

    assert!(!diags.has_errors());
    assert_eq!(diags.lint_count(), 0);
    assert_eq!(
        module.functions[0].local(n).unwrap().ptr,
        SmartPtrKind::None
    );
    assert_eq!(
        module.functions[0].local(msg).unwrap().ptr,
        SmartPtrKind::None
    );
}

#[test]
fn match_scrutinee_borrowed_when_live_after_and_moved_on_last_use() {
    let mut mb = ModuleBuilder::new("match_own", FileId(0));
    let e_id = mb.add_enum(
        "Msg",
        true,
        vec![("Text", vec![("s", BirType::Str)]), ("Quit", vec![])],
        vec![DeriveKind::Debug, DeriveKind::Clone],
    );
    let e_ty = BirType::Enum {
        id: e_id,
        name: "Msg".into(),
        type_args: vec![],
    };

    let mut f = mb.start_fn("main", BirType::Unit);
    let m1 = f.add_local("m1", e_ty.clone(), false);
    let m2 = f.add_local("m2", e_ty.clone(), false);
    let b1 = f.add_local("b1", BirType::Str, false);
    let b2 = f.add_local("b2", BirType::Str, false);

    let mk_msg = || {
        BirExpr::new(
            BirExprKind::EnumInit {
                enum_id: e_id,
                enum_name: "Msg".into(),
                variant: "Text".into(),
                type_args: vec![],
                fields: vec![(Some("s".into()), expr_str("hi"))],
            },
            e_ty.clone(),
            Span::dummy(),
        )
    };
    f.stmt_let(m1, mk_msg());
    f.stmt_let(m2, mk_msg());

    // Match m1, then print m1 afterwards -> m1 MUST be borrowed!
    f.push_stmt(BirStmt::new(
        BirStmtKind::Match {
            scrutinee: expr_local(m1, e_ty.clone()),
            arms: vec![bag_bir::BirMatchArm {
                pattern: bag_bir::BirPattern::Variant {
                    enum_name: "Msg".into(),
                    variant: "Text".into(),
                    fields: vec![(
                        Some("s".into()),
                        bag_bir::BirPattern::Bind {
                            local: b1,
                            mode: BorrowMode::Owned,
                        },
                    )],
                },
                guard: None,
                body: vec![BirStmt::new(
                    BirStmtKind::Expr(expr_call_builtin(
                        "print",
                        vec![expr_local(b1, BirType::Str)],
                        BirType::Unit,
                    )),
                    Span::dummy(),
                )],
                span: Span::dummy(),
            }],
        },
        Span::dummy(),
    ));
    f.stmt_expr(expr_call_builtin(
        "print",
        vec![expr_local(m1, e_ty.clone())],
        BirType::Unit,
    ));

    // Match m2 on last use -> m2 MUST be moved!
    f.push_stmt(BirStmt::new(
        BirStmtKind::Match {
            scrutinee: expr_local(m2, e_ty.clone()),
            arms: vec![bag_bir::BirMatchArm {
                pattern: bag_bir::BirPattern::Variant {
                    enum_name: "Msg".into(),
                    variant: "Text".into(),
                    fields: vec![(
                        Some("s".into()),
                        bag_bir::BirPattern::Bind {
                            local: b2,
                            mode: BorrowMode::Owned,
                        },
                    )],
                },
                guard: None,
                body: vec![BirStmt::new(
                    BirStmtKind::Expr(expr_call_builtin(
                        "print",
                        vec![expr_local(b2, BirType::Str)],
                        BirType::Unit,
                    )),
                    Span::dummy(),
                )],
                span: Span::dummy(),
            }],
        },
        Span::dummy(),
    ));
    mb.push_fn(f.build());

    let mut module = mb.build();
    let mut diags = DiagnosticBag::new();
    analyze(&mut module, &OwnershipConfig { strict: true }, &mut diags);

    assert!(!diags.has_errors());
    assert_eq!(diags.lint_count(), 0);
    let body = &module.functions[0].body;
    assert!(matches!(
        &body[2].kind,
        BirStmtKind::Match { scrutinee, .. } if matches!(scrutinee.kind, BirExprKind::Borrow(_))
    ));
    assert!(matches!(
        &body[4].kind,
        BirStmtKind::Match { scrutinee, .. } if matches!(scrutinee.kind, BirExprKind::Move(_))
    ));
}

#[test]
fn print_non_copy_field_and_last_use_field_move_emit_no_false_l0001() {
    let mut mb = ModuleBuilder::new("field_own", FileId(0));
    let msg_id = mb.add_struct(
        "BoxedMsg",
        true,
        vec![("text", BirType::Str, true)],
        vec![DeriveKind::Debug, DeriveKind::Clone],
    );
    let msg_ty = BirType::Struct {
        id: msg_id,
        name: "BoxedMsg".into(),
        type_args: vec![],
    };

    // def make_msg(s: str) -> BoxedMsg: return BoxedMsg(text=s)
    let make_id = mb.next_fn_id();
    let mut make = mb.start_fn("make_msg", msg_ty.clone());
    let ps = make.add_param("s", BirType::Str, BorrowMode::Owned);
    make.stmt_return(Some(BirExpr::new(
        BirExprKind::StructInit {
            struct_id: msg_id,
            name: "BoxedMsg".into(),
            type_args: vec![],
            fields: vec![("text".into(), expr_local(ps, BirType::Str))],
        },
        msg_ty.clone(),
        Span::dummy(),
    )));
    mb.push_fn(make.build());

    // def unwrap_text(m: BoxedMsg) -> str: return m.text  (last use of `m`, MUST move without L0001!)
    let mut unwrap_f = mb.start_fn("unwrap_text", BirType::Str);
    let pm = unwrap_f.add_param("m", msg_ty.clone(), BorrowMode::Owned);
    unwrap_f.stmt_return(Some(BirExpr::new(
        BirExprKind::Field {
            base: Box::new(expr_local(pm, msg_ty.clone())),
            field: "text".into(),
        },
        BirType::Str,
        Span::dummy(),
    )));
    mb.push_fn(unwrap_f.build());

    // def main(): let s = "moved"; let m = make_msg(s); print(m.text)
    let mut main = mb.start_fn("main", BirType::Unit);
    let s = main.add_local("s", BirType::Str, false);
    let m = main.add_local("m", msg_ty.clone(), false);
    main.stmt_let(s, expr_str("moved"));
    main.stmt_let(
        m,
        expr_call_fn(
            make_id,
            "make_msg",
            vec![expr_local(s, BirType::Str)],
            msg_ty.clone(),
        ),
    );
    main.stmt_expr(expr_call_builtin(
        "print",
        vec![BirExpr::new(
            BirExprKind::Field {
                base: Box::new(expr_local(m, msg_ty)),
                field: "text".into(),
            },
            BirType::Str,
            Span::dummy(),
        )],
        BirType::Unit,
    ));
    mb.push_fn(main.build());

    let mut module = mb.build();
    let mut diags = DiagnosticBag::new();
    analyze(&mut module, &OwnershipConfig { strict: true }, &mut diags);

    assert!(
        !diags.has_errors(),
        "unexpected diagnostics: {:?}",
        diags.diagnostics()
    );
    assert_eq!(diags.lint_count(), 0);
    let printed = pretty_print(&module);
    assert!(printed.contains("return move(_0.text);"));
    assert!(printed.contains("@builtin::print(&(_1.text));"));
}

#[test]
fn single_thread_local_aliasing_infers_rc_and_rc_refcell_and_preserves_explicit_shared() {
    // 1. Read-only local aliasing (`let d = Data(42); let a = d; let b = d; print(a.v + b.v - 42)`) -> Rc + L0002, 0 L0001
    let build_aliased = |mutate_alias: bool| {
        let mut mb = ModuleBuilder::new("local_alias", FileId(0));
        let cell_id = mb.add_struct(
            "Cell",
            true,
            vec![("v", BirType::I32, true)],
            vec![
                DeriveKind::Debug,
                DeriveKind::Clone,
                DeriveKind::PartialEq,
                DeriveKind::Eq,
                DeriveKind::Hash,
            ],
        );
        let cell_ty = BirType::Struct {
            id: cell_id,
            name: "Cell".into(),
            type_args: vec![],
        };

        let mut main = mb.start_fn("main", BirType::Unit);
        let c = main.add_local("c", cell_ty.clone(), false);
        let a = main.add_local("a", cell_ty.clone(), false);
        let b = main.add_local("b", cell_ty.clone(), false);
        main.stmt_let(
            c,
            BirExpr::new(
                BirExprKind::StructInit {
                    struct_id: cell_id,
                    name: "Cell".into(),
                    type_args: vec![],
                    fields: vec![("v".into(), expr_i32(10))],
                },
                cell_ty.clone(),
                Span::dummy(),
            ),
        );
        main.stmt_let(a, expr_local(c, cell_ty.clone()));
        main.stmt_let(b, expr_local(c, cell_ty.clone()));
        if mutate_alias {
            main.push_stmt(BirStmt::new(
                BirStmtKind::AugAssign {
                    target: BirPlace::Field {
                        base: Box::new(BirPlace::Local(a)),
                        field: "v".into(),
                    },
                    op: BirBinOp::Add,
                    value: expr_i32(1),
                },
                Span::dummy(),
            ));
        }
        main.stmt_expr(expr_call_builtin(
            "print",
            vec![BirExpr::new(
                BirExprKind::Field {
                    base: Box::new(expr_local(b, cell_ty)),
                    field: "v".into(),
                },
                BirType::I32,
                Span::dummy(),
            )],
            BirType::Unit,
        ));
        mb.push_fn(main.build());
        mb.build()
    };

    // Read-only local aliasing -> Rc + 1x L0002 (no L0001).
    let mut m_rc = build_aliased(false);
    let mut d_rc = DiagnosticBag::new();
    analyze(&mut m_rc, &OwnershipConfig::default(), &mut d_rc);
    assert_eq!(d_rc.lint_count(), 1);
    assert_eq!(d_rc.diagnostics()[0].code, Some(codes::L0002));
    for local in &m_rc.functions[0].locals[..3] {
        assert_eq!(local.ptr, SmartPtrKind::Rc);
    }
    let p_rc = pretty_print(&m_rc);
    assert!(p_rc.contains("let _1 = clone(_0);"));
    assert!(p_rc.contains("let _2 = move(_0);"));
    assert!(p_rc.contains("unwrap<Rc>(_2).v"));

    // Mutated local aliasing (`a.v += 1`) -> RcRefCell on c, a, b + 1x L0002 (no L0001).
    let mut m_mut = build_aliased(true);
    let mut d_mut = DiagnosticBag::new();
    analyze(&mut m_mut, &OwnershipConfig::default(), &mut d_mut);
    assert_eq!(d_mut.lint_count(), 1);
    assert_eq!(d_mut.diagnostics()[0].code, Some(codes::L0002));
    for local in &m_mut.functions[0].locals[..3] {
        assert_eq!(local.ptr, SmartPtrKind::RcRefCell);
        assert!(!local.is_mut);
    }
    let p_mut = pretty_print(&m_mut);
    assert!(p_mut.contains("implicit_wrap<Rc<RefCell>>"));
    assert!(p_mut.contains("*(_1).v += 1;"));
    assert!(p_mut.contains("unwrap<Rc<RefCell>>(_2).v"));

    // 2. Single move (`let x = c; print(x.v)`) must NOT trigger Rc!
    let mut mb_single = ModuleBuilder::new("single_move", FileId(0));
    let item_id = mb_single.add_struct(
        "Item",
        true,
        vec![("v", BirType::I32, true)],
        vec![DeriveKind::Debug, DeriveKind::Clone],
    );
    let item_ty = BirType::Struct {
        id: item_id,
        name: "Item".into(),
        type_args: vec![],
    };
    let mut f_single = mb_single.start_fn("main", BirType::Unit);
    let orig = f_single.add_local("orig", item_ty.clone(), false);
    let moved = f_single.add_local("moved", item_ty.clone(), false);
    f_single.stmt_let(
        orig,
        BirExpr::new(
            BirExprKind::StructInit {
                struct_id: item_id,
                name: "Item".into(),
                type_args: vec![],
                fields: vec![("v".into(), expr_i32(9))],
            },
            item_ty.clone(),
            Span::dummy(),
        ),
    );
    f_single.stmt_let(moved, expr_local(orig, item_ty.clone()));
    f_single.stmt_expr(expr_call_builtin(
        "print",
        vec![BirExpr::new(
            BirExprKind::Field {
                base: Box::new(expr_local(moved, item_ty.clone())),
                field: "v".into(),
            },
            BirType::I32,
            Span::dummy(),
        )],
        BirType::Unit,
    ));
    mb_single.push_fn(f_single.build());
    let mut m_single = mb_single.build();
    let mut d_single = DiagnosticBag::new();
    analyze(
        &mut m_single,
        &OwnershipConfig { strict: true },
        &mut d_single,
    );
    assert!(!d_single.has_errors());
    assert_eq!(d_single.lint_count(), 0);
    assert_eq!(
        m_single.functions[0].local(orig).unwrap().ptr,
        SmartPtrKind::None
    );
    assert_eq!(
        m_single.functions[0].local(moved).unwrap().ptr,
        SmartPtrKind::None
    );

    // 3. Explicit `shared[Item]` aliased (`let item: shared[Item] = Item(9); let alias = item; print(alias.v)`)
    // must keep `Rc` handle on `alias` without unwrapping `item` and emit ZERO lints under `--strict`!
    let mut mb_exp = ModuleBuilder::new("explicit_shared_alias", FileId(0));
    let e_item_id = mb_exp.add_struct(
        "Item",
        true,
        vec![("v", BirType::I32, true)],
        vec![DeriveKind::Debug, DeriveKind::Clone],
    );
    let e_item_ty = BirType::Struct {
        id: e_item_id,
        name: "Item".into(),
        type_args: vec![],
    };
    let rc_item_ty = BirType::smart_ptr(SmartPtrKind::Rc, e_item_ty.clone());
    let mut f_exp = mb_exp.start_fn("main", BirType::Unit);
    let it = f_exp.add_local("item", rc_item_ty.clone(), false);
    let al = f_exp.add_local("alias", rc_item_ty.clone(), false);
    f_exp.stmt_let(
        it,
        BirExpr::new(
            BirExprKind::WrapPtr {
                kind: SmartPtrKind::Rc,
                expr: Box::new(BirExpr::new(
                    BirExprKind::StructInit {
                        struct_id: e_item_id,
                        name: "Item".into(),
                        type_args: vec![],
                        fields: vec![("v".into(), expr_i32(9))],
                    },
                    e_item_ty,
                    Span::dummy(),
                )),
                implicit: false,
            },
            rc_item_ty.clone(),
            Span::dummy(),
        ),
    );
    f_exp.stmt_let(al, expr_local(it, rc_item_ty.clone()));
    f_exp.stmt_expr(expr_call_builtin(
        "print",
        vec![BirExpr::new(
            BirExprKind::Field {
                base: Box::new(expr_local(al, rc_item_ty)),
                field: "v".into(),
            },
            BirType::I32,
            Span::dummy(),
        )],
        BirType::Unit,
    ));
    mb_exp.push_fn(f_exp.build());
    let mut m_exp = mb_exp.build();
    let mut d_exp = DiagnosticBag::new();
    analyze(&mut m_exp, &OwnershipConfig { strict: true }, &mut d_exp);
    assert!(!d_exp.has_errors());
    assert_eq!(d_exp.lint_count(), 0);
    assert_eq!(m_exp.functions[0].local(it).unwrap().ptr, SmartPtrKind::Rc);
    assert_eq!(m_exp.functions[0].local(al).unwrap().ptr, SmartPtrKind::Rc);
    let p_exp = pretty_print(&m_exp);
    assert!(p_exp.contains("let _1 = move(_0);"));
    assert!(p_exp.contains("unwrap<Rc>(_1).v"));
}

#[test]
fn non_clone_vec_pushed_then_moved_does_not_wrap_in_rcrefcell() {
    // Non-Clone handle type (`TaskHandle` derives only `Debug`, not `Clone`).
    let mut mb = ModuleBuilder::new("non_clone_vec_push_move", FileId(0));
    let task_id = mb.add_struct(
        "TaskHandle",
        true,
        vec![("id", BirType::I32, true)],
        vec![DeriveKind::Debug],
    );
    let task_ty = BirType::Struct {
        id: task_id,
        name: "TaskHandle".into(),
        type_args: vec![],
    };
    let list_task_ty = BirType::list(task_ty.clone());

    // `consume_tasks(tasks)` returns `tasks`, forcing Phase 3 to infer `BorrowMode::Owned`.
    let join_all_id = mb.next_fn_id();
    let mut join_all = mb.start_fn("consume_tasks", list_task_ty.clone());
    let p_tasks = join_all.add_param("tasks", list_task_ty.clone(), BorrowMode::Owned);
    join_all.stmt_return(Some(expr_local(p_tasks, list_task_ty.clone())));
    mb.push_fn(join_all.build());

    let mut main = mb.start_fn("main", list_task_ty.clone());
    let tasks = main.add_local("tasks", list_task_ty.clone(), false);
    let item = main.add_local("item", task_ty.clone(), false);
    main.stmt_let(
        tasks,
        BirExpr::new(
            BirExprKind::List(vec![]),
            list_task_ty.clone(),
            Span::dummy(),
        ),
    );
    main.stmt_let(
        item,
        BirExpr::new(
            BirExprKind::StructInit {
                struct_id: task_id,
                name: "TaskHandle".into(),
                type_args: vec![],
                fields: vec![("id".into(), expr_i32(1))],
            },
            task_ty.clone(),
            Span::dummy(),
        ),
    );
    main.stmt_expr(expr_method(
        expr_local(tasks, list_task_ty.clone()),
        "push",
        vec![expr_local(item, task_ty)],
        BirType::Unit,
    ));
    main.stmt_return(Some(expr_call_fn(
        join_all_id,
        "consume_tasks",
        vec![expr_local(tasks, list_task_ty.clone())],
        list_task_ty,
    )));
    mb.push_fn(main.build());

    let mut module = mb.build();
    let mut diags = DiagnosticBag::new();
    analyze(&mut module, &OwnershipConfig { strict: true }, &mut diags);

    assert!(
        !diags.has_errors(),
        "unexpected diagnostics: {:?}",
        diags.diagnostics()
    );
    assert_eq!(diags.lint_count(), 0);
    let tasks_local = module.functions[1].local(tasks).unwrap();
    assert_eq!(tasks_local.ptr, SmartPtrKind::None);
    assert!(tasks_local.is_mut);
    let printed = pretty_print(&module);
    assert!(
        !printed.contains("Rc<RefCell>"),
        "unexpected RcRefCell:\n{printed}"
    );
    assert!(
        printed.contains("move(_0)"),
        "expected final move on tasks:\n{printed}"
    );
}
