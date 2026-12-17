//! Hand-built BIR module fixtures for standalone backend, ownership, and end-to-end `rustc` testing.

use bag_bir::builder::*;
use bag_bir::{
    BirBinOp, BirCallee, BirConst, BirExpr, BirExprKind, BirFormatPart, BirLit, BirLocal,
    BirMatchArm, BirModule, BirParam, BirPattern, BirPlace, BirStmt, BirStmtKind, BirType,
    BorrowMode, DeriveKind, GenericParam, LocalId, SmartPtrKind, TraitBound, TypeParamId,
};
use bag_span::{FileId, Span};

/// Builds a `hello` BIR module:
///
/// ```text
/// pub def main():
///     print("hello, baguette!")
/// ```
pub fn hello_module() -> BirModule {
    let mut mb = ModuleBuilder::new("hello", FileId(0));
    let mut main_fn = mb.start_fn("main", BirType::Unit).set_pub(true);
    main_fn.stmt_expr(expr_call_builtin(
        "print",
        vec![expr_str("hello, baguette!")],
        BirType::Unit,
    ));
    mb.push_fn(main_fn.build());
    mb.build()
}

/// Builds a recursive `fib` BIR module:
///
/// ```text
/// pub def fib(n: i32) -> i32:
///     if n <= 1:
///         return n
///     return fib(n - 1) + fib(n - 2)
///
/// pub def main():
///     print(fib(10))
/// ```
pub fn fib_module() -> BirModule {
    let mut mb = ModuleBuilder::new("fib", FileId(0));

    let fib_id = mb.next_fn_id();
    let mut fib_fn = mb.start_fn("fib", BirType::int()).set_pub(true);
    let n = fib_fn.add_param("n", BirType::int(), BorrowMode::Owned);

    let cond = expr_binary(
        BirBinOp::Le,
        expr_copy(expr_local(n, BirType::int())),
        expr_i32(1),
        BirType::Bool,
    );
    let base_ret = vec![BirStmt::new(
        BirStmtKind::Return(Some(expr_copy(expr_local(n, BirType::int())))),
        Span::dummy(),
    )];
    fib_fn.stmt_if(cond, base_ret, Vec::new());

    let n_minus_1 = expr_binary(
        BirBinOp::Sub,
        expr_copy(expr_local(n, BirType::int())),
        expr_i32(1),
        BirType::int(),
    );
    let n_minus_2 = expr_binary(
        BirBinOp::Sub,
        expr_copy(expr_local(n, BirType::int())),
        expr_i32(2),
        BirType::int(),
    );
    let rec_sum = expr_binary(
        BirBinOp::Add,
        expr_call_fn(fib_id, "fib", vec![n_minus_1], BirType::int()),
        expr_call_fn(fib_id, "fib", vec![n_minus_2], BirType::int()),
        BirType::int(),
    );
    fib_fn.stmt_return(Some(rec_sum));
    mb.push_fn(fib_fn.build());

    let mut main_fn = mb.start_fn("main", BirType::Unit).set_pub(true);
    let call_fib_10 = expr_call_fn(fib_id, "fib", vec![expr_i32(10)], BirType::int());
    main_fn.stmt_expr(expr_call_builtin("print", vec![call_fib_10], BirType::Unit));
    mb.push_fn(main_fn.build());

    mb.build()
}

/// Builds a `Counter` struct with `&mut self` (`inc`) and `&self` (`get`) methods.
///
/// Exercises method deduplication (`BirStruct.methods` referencing `FnId`s in `BirModule.functions`).
pub fn struct_methods_module() -> BirModule {
    let mut mb = ModuleBuilder::new("struct_methods", FileId(0));
    let counter_id = mb.add_struct(
        "Counter",
        true,
        vec![("value", BirType::I32, true)],
        vec![DeriveKind::Debug, DeriveKind::Clone],
    );
    let counter_ty = BirType::Struct {
        id: counter_id,
        name: "Counter".into(),
        type_args: Vec::new(),
    };

    // Method 1: pub fn inc(&mut self, delta: i32)
    let inc_fn = mb.start_fn("inc", BirType::Unit).set_pub(true);
    let self_inc = LocalId(0);
    let mut built_inc = inc_fn.build();
    built_inc.locals.push(BirLocal {
        id: self_inc,
        name: "self".into(),
        ty: counter_ty.clone(),
        is_mut: true,
        ptr: SmartPtrKind::None,
        span: Span::dummy(),
    });
    built_inc.params.push(BirParam {
        local: self_inc,
        name: "self".into(),
        ty: counter_ty.clone(),
        borrow: BorrowMode::MutRef,
        is_self: true,
        span: Span::dummy(),
    });
    let delta_id = LocalId(1);
    built_inc.locals.push(BirLocal {
        id: delta_id,
        name: "delta".into(),
        ty: BirType::I32,
        is_mut: false,
        ptr: SmartPtrKind::None,
        span: Span::dummy(),
    });
    built_inc.params.push(BirParam {
        local: delta_id,
        name: "delta".into(),
        ty: BirType::I32,
        borrow: BorrowMode::Owned,
        is_self: false,
        span: Span::dummy(),
    });
    built_inc.body.push(BirStmt::new(
        BirStmtKind::AugAssign {
            target: BirPlace::Field {
                base: Box::new(BirPlace::Local(self_inc)),
                field: "value".into(),
            },
            op: BirBinOp::Add,
            value: expr_copy(expr_local(delta_id, BirType::I32)),
        },
        Span::new(FileId(0), 20, 40),
    ));
    let inc_fn_id = mb.push_fn(built_inc);

    // Method 2: pub fn get(&self) -> i32
    let mut built_get = mb.start_fn("get", BirType::I32).set_pub(true).build();
    let self_get = LocalId(0);
    built_get.locals.push(BirLocal {
        id: self_get,
        name: "self".into(),
        ty: counter_ty.clone(),
        is_mut: false,
        ptr: SmartPtrKind::None,
        span: Span::dummy(),
    });
    built_get.params.push(BirParam {
        local: self_get,
        name: "self".into(),
        ty: counter_ty.clone(),
        borrow: BorrowMode::SharedRef,
        is_self: true,
        span: Span::dummy(),
    });
    built_get.body.push(BirStmt::new(
        BirStmtKind::Return(Some(BirExpr::new(
            BirExprKind::Field {
                base: Box::new(expr_local(self_get, counter_ty.clone())),
                field: "value".into(),
            },
            BirType::I32,
            Span::dummy(),
        ))),
        Span::new(FileId(0), 50, 65),
    ));
    let get_fn_id = mb.push_fn(built_get);

    // main()
    let mut main_fn = mb.start_fn("main", BirType::Unit).set_pub(true);
    let c = main_fn.add_local("c", counter_ty.clone(), true);
    main_fn.stmt_let(
        c,
        BirExpr::new(
            BirExprKind::StructInit {
                struct_id: counter_id,
                name: "Counter".into(),
                type_args: Vec::new(),
                fields: vec![("value".into(), expr_i32(10))],
            },
            counter_ty.clone(),
            Span::new(FileId(0), 80, 100),
        ),
    );
    main_fn.stmt_expr(BirExpr::new(
        BirExprKind::Call {
            callee: BirCallee::Method {
                receiver: Box::new(BirExpr::new(
                    BirExprKind::MutBorrow(Box::new(expr_local(c, counter_ty.clone()))),
                    BirType::borrowed(BorrowMode::MutRef, counter_ty.clone()),
                    Span::dummy(),
                )),
                name: "inc".into(),
            },
            type_args: Vec::new(),
            args: vec![expr_i32(32)],
        },
        BirType::Unit,
        Span::dummy(),
    ));
    let get_call = BirExpr::new(
        BirExprKind::Call {
            callee: BirCallee::Method {
                receiver: Box::new(expr_borrow(expr_local(c, counter_ty.clone()))),
                name: "get".into(),
            },
            type_args: Vec::new(),
            args: Vec::new(),
        },
        BirType::I32,
        Span::dummy(),
    );
    main_fn.stmt_expr(expr_call_builtin("print", vec![get_call], BirType::Unit));
    mb.push_fn(main_fn.build());

    let mut module = mb.build();
    module.structs[0].methods.push(inc_fn_id);
    module.structs[0].methods.push(get_fn_id);
    module
}

/// Builds an algebraic `Shape` enum with `match` pattern matching.
pub fn enum_match_module() -> BirModule {
    let mut mb = ModuleBuilder::new("enum_match", FileId(0));
    let shape_id = mb.add_enum(
        "Shape",
        true,
        vec![
            ("Rect", vec![("w", BirType::I32), ("h", BirType::I32)]),
            ("Square", vec![("0", BirType::I32)]),
            ("Point", vec![]),
        ],
        vec![DeriveKind::Debug, DeriveKind::Clone, DeriveKind::PartialEq],
    );
    let shape_ty = BirType::Enum {
        id: shape_id,
        name: "Shape".into(),
        type_args: Vec::new(),
    };

    let area_id = mb.next_fn_id();
    let mut area_fn = mb.start_fn("area", BirType::I32).set_pub(true);
    let s_param = area_fn.add_param("s", shape_ty.clone(), BorrowMode::SharedRef);
    let w_local = area_fn.add_local("w", BirType::I32, false);
    let h_local = area_fn.add_local("h", BirType::I32, false);
    let side_local = area_fn.add_local("side", BirType::I32, false);

    area_fn.push_stmt(BirStmt::new(
        BirStmtKind::Match {
            scrutinee: expr_local(
                s_param,
                BirType::borrowed(BorrowMode::SharedRef, shape_ty.clone()),
            ),
            arms: vec![
                BirMatchArm {
                    pattern: BirPattern::Variant {
                        enum_name: "Shape".into(),
                        variant: "Rect".into(),
                        fields: vec![
                            (
                                Some("w".into()),
                                BirPattern::Bind {
                                    local: w_local,
                                    mode: BorrowMode::Owned,
                                },
                            ),
                            (
                                Some("h".into()),
                                BirPattern::Bind {
                                    local: h_local,
                                    mode: BorrowMode::Owned,
                                },
                            ),
                        ],
                    },
                    guard: None,
                    body: vec![BirStmt::new(
                        BirStmtKind::Return(Some(expr_binary(
                            BirBinOp::Mul,
                            expr_copy(expr_local(w_local, BirType::I32)),
                            expr_copy(expr_local(h_local, BirType::I32)),
                            BirType::I32,
                        ))),
                        Span::dummy(),
                    )],
                    span: Span::dummy(),
                },
                BirMatchArm {
                    pattern: BirPattern::Variant {
                        enum_name: "Shape".into(),
                        variant: "Square".into(),
                        fields: vec![(
                            None,
                            BirPattern::Bind {
                                local: side_local,
                                mode: BorrowMode::Owned,
                            },
                        )],
                    },
                    guard: None,
                    body: vec![BirStmt::new(
                        BirStmtKind::Return(Some(expr_binary(
                            BirBinOp::Mul,
                            expr_copy(expr_local(side_local, BirType::I32)),
                            expr_copy(expr_local(side_local, BirType::I32)),
                            BirType::I32,
                        ))),
                        Span::dummy(),
                    )],
                    span: Span::dummy(),
                },
                BirMatchArm {
                    pattern: BirPattern::Variant {
                        enum_name: "Shape".into(),
                        variant: "Point".into(),
                        fields: vec![],
                    },
                    guard: None,
                    body: vec![BirStmt::new(
                        BirStmtKind::Return(Some(expr_i32(0))),
                        Span::dummy(),
                    )],
                    span: Span::dummy(),
                },
            ],
        },
        Span::dummy(),
    ));
    mb.push_fn(area_fn.build());

    let mut main_fn = mb.start_fn("main", BirType::Unit).set_pub(true);
    let r = main_fn.add_local("r", shape_ty.clone(), false);
    main_fn.stmt_let(
        r,
        BirExpr::new(
            BirExprKind::EnumInit {
                enum_id: shape_id,
                enum_name: "Shape".into(),
                variant: "Rect".into(),
                type_args: Vec::new(),
                fields: vec![
                    (Some("w".into()), expr_i32(6)),
                    (Some("h".into()), expr_i32(7)),
                ],
            },
            shape_ty.clone(),
            Span::dummy(),
        ),
    );
    let sq = main_fn.add_local("sq", shape_ty.clone(), false);
    main_fn.stmt_let(
        sq,
        BirExpr::new(
            BirExprKind::EnumInit {
                enum_id: shape_id,
                enum_name: "Shape".into(),
                variant: "Square".into(),
                type_args: Vec::new(),
                fields: vec![(None, expr_i32(5))],
            },
            shape_ty.clone(),
            Span::dummy(),
        ),
    );
    let pt = main_fn.add_local("pt", shape_ty.clone(), false);
    main_fn.stmt_let(
        pt,
        BirExpr::new(
            BirExprKind::EnumInit {
                enum_id: shape_id,
                enum_name: "Shape".into(),
                variant: "Point".into(),
                type_args: Vec::new(),
                fields: vec![],
            },
            shape_ty.clone(),
            Span::dummy(),
        ),
    );
    let total = expr_binary(
        BirBinOp::Add,
        expr_binary(
            BirBinOp::Add,
            expr_call_fn(
                area_id,
                "area",
                vec![expr_borrow(expr_local(r, shape_ty.clone()))],
                BirType::I32,
            ),
            expr_call_fn(
                area_id,
                "area",
                vec![expr_borrow(expr_local(sq, shape_ty.clone()))],
                BirType::I32,
            ),
            BirType::I32,
        ),
        expr_call_fn(
            area_id,
            "area",
            vec![expr_borrow(expr_local(pt, shape_ty))],
            BirType::I32,
        ),
        BirType::I32,
    );
    main_fn.stmt_expr(expr_call_builtin("print", vec![total], BirType::Unit));
    mb.push_fn(main_fn.build());
    mb.build()
}

/// Builds a fixture exercising `BirExprKind::Clone { implicit: true }` on a non-Copy `String`.
pub fn auto_clone_module() -> BirModule {
    let mut mb = ModuleBuilder::new("auto_clone", FileId(0));

    let consume_id = mb.next_fn_id();
    let mut consume_fn = mb.start_fn("consume", BirType::Unit).set_pub(true);
    let s = consume_fn.add_param("s", BirType::Str, BorrowMode::Owned);
    consume_fn.stmt_expr(expr_call_builtin(
        "print",
        vec![expr_move(expr_local(s, BirType::Str))],
        BirType::Unit,
    ));
    mb.push_fn(consume_fn.build());

    let mut main_fn = mb.start_fn("main", BirType::Unit).set_pub(true);
    let msg = main_fn.add_local("msg", BirType::Str, false);
    main_fn.stmt_let(msg, expr_str("baguette"));
    let cloned = BirExpr::new(
        BirExprKind::Clone {
            expr: Box::new(expr_local(msg, BirType::Str)),
            implicit: true,
        },
        BirType::Str,
        Span::dummy(),
    );
    main_fn.stmt_expr(expr_call_fn(
        consume_id,
        "consume",
        vec![cloned],
        BirType::Unit,
    ));
    main_fn.stmt_expr(expr_call_fn(
        consume_id,
        "consume",
        vec![expr_move(expr_local(msg, BirType::Str))],
        BirType::Unit,
    ));
    mb.push_fn(main_fn.build());
    mb.build()
}

/// Builds a recursive `Box` linked list (`Node { val: i32, next: Option<Box<Node>> }`) and sums it.
pub fn recursive_box_list_module() -> BirModule {
    let mut mb = ModuleBuilder::new("recursive_box_list", FileId(0));
    let node_id = bag_bir::StructId(0);
    let node_ty = BirType::Struct {
        id: node_id,
        name: "Node".into(),
        type_args: Vec::new(),
    };
    let next_ty = BirType::option(BirType::smart_ptr(SmartPtrKind::Box, node_ty.clone()));
    let assigned_id = mb.add_struct(
        "Node",
        true,
        vec![("val", BirType::I32, true), ("next", next_ty.clone(), true)],
        vec![DeriveKind::Debug, DeriveKind::Clone],
    );
    debug_assert_eq!(assigned_id, node_id);

    // fn sum_list(node: &Node) -> i32
    let sum_id = mb.next_fn_id();
    let mut sum_fn = mb.start_fn("sum_list", BirType::I32).set_pub(true);
    let n_param = sum_fn.add_param("node", node_ty.clone(), BorrowMode::SharedRef);
    let tail_local = sum_fn.add_local(
        "tail",
        BirType::smart_ptr(SmartPtrKind::Box, node_ty.clone()),
        false,
    );

    let val_expr = BirExpr::new(
        BirExprKind::Field {
            base: Box::new(expr_local(n_param, node_ty.clone())),
            field: "val".into(),
        },
        BirType::I32,
        Span::dummy(),
    );
    let next_ref = BirExpr::new(
        BirExprKind::Borrow(Box::new(BirExpr::new(
            BirExprKind::Field {
                base: Box::new(expr_local(n_param, node_ty.clone())),
                field: "next".into(),
            },
            next_ty.clone(),
            Span::dummy(),
        ))),
        BirType::borrowed(BorrowMode::SharedRef, next_ty.clone()),
        Span::dummy(),
    );
    sum_fn.push_stmt(BirStmt::new(
        BirStmtKind::Match {
            scrutinee: next_ref,
            arms: vec![
                BirMatchArm {
                    pattern: BirPattern::Variant {
                        enum_name: String::new(),
                        variant: "Some".into(),
                        fields: vec![(
                            None,
                            BirPattern::Bind {
                                local: tail_local,
                                mode: BorrowMode::Owned,
                            },
                        )],
                    },
                    guard: None,
                    body: vec![BirStmt::new(
                        BirStmtKind::Return(Some(expr_binary(
                            BirBinOp::Add,
                            val_expr.clone(),
                            expr_call_fn(
                                sum_id,
                                "sum_list",
                                vec![expr_local(tail_local, node_ty.clone())],
                                BirType::I32,
                            ),
                            BirType::I32,
                        ))),
                        Span::dummy(),
                    )],
                    span: Span::dummy(),
                },
                BirMatchArm {
                    pattern: BirPattern::Variant {
                        enum_name: String::new(),
                        variant: "None".into(),
                        fields: vec![],
                    },
                    guard: None,
                    body: vec![BirStmt::new(
                        BirStmtKind::Return(Some(val_expr)),
                        Span::dummy(),
                    )],
                    span: Span::dummy(),
                },
            ],
        },
        Span::dummy(),
    ));
    mb.push_fn(sum_fn.build());

    // main: Node(10, Some(Box(Node(20, Some(Box(Node(30, None))))))) -> sum == 60
    let mut main_fn = mb.start_fn("main", BirType::Unit).set_pub(true);
    let n3 = BirExpr::new(
        BirExprKind::StructInit {
            struct_id: node_id,
            name: "Node".into(),
            type_args: Vec::new(),
            fields: vec![
                ("val".into(), expr_i32(30)),
                (
                    "next".into(),
                    BirExpr::new(
                        BirExprKind::Lit(BirLit::None),
                        next_ty.clone(),
                        Span::dummy(),
                    ),
                ),
            ],
        },
        node_ty.clone(),
        Span::dummy(),
    );
    let n2 = BirExpr::new(
        BirExprKind::StructInit {
            struct_id: node_id,
            name: "Node".into(),
            type_args: Vec::new(),
            fields: vec![
                ("val".into(), expr_i32(20)),
                (
                    "next".into(),
                    BirExpr::new(
                        BirExprKind::Some(Box::new(BirExpr::new(
                            BirExprKind::WrapPtr {
                                kind: SmartPtrKind::Box,
                                expr: Box::new(n3),
                                implicit: true,
                            },
                            BirType::smart_ptr(SmartPtrKind::Box, node_ty.clone()),
                            Span::dummy(),
                        ))),
                        next_ty.clone(),
                        Span::dummy(),
                    ),
                ),
            ],
        },
        node_ty.clone(),
        Span::dummy(),
    );
    let head = main_fn.add_local("head", node_ty.clone(), false);
    main_fn.stmt_let(
        head,
        BirExpr::new(
            BirExprKind::StructInit {
                struct_id: node_id,
                name: "Node".into(),
                type_args: Vec::new(),
                fields: vec![
                    ("val".into(), expr_i32(10)),
                    (
                        "next".into(),
                        BirExpr::new(
                            BirExprKind::Some(Box::new(BirExpr::new(
                                BirExprKind::WrapPtr {
                                    kind: SmartPtrKind::Box,
                                    expr: Box::new(n2),
                                    implicit: true,
                                },
                                BirType::smart_ptr(SmartPtrKind::Box, node_ty.clone()),
                                Span::dummy(),
                            ))),
                            next_ty,
                            Span::dummy(),
                        ),
                    ),
                ],
            },
            node_ty.clone(),
            Span::dummy(),
        ),
    );
    let total = expr_call_fn(
        sum_id,
        "sum_list",
        vec![expr_borrow(expr_local(head, node_ty))],
        BirType::I32,
    );
    main_fn.stmt_expr(expr_call_builtin("print", vec![total], BirType::Unit));
    mb.push_fn(main_fn.build());
    mb.build()
}

/// Builds a fallible module exercising `raises`, `Raise`, `TryPropagate` (`?`), and `main() -> Result<(), E>`.
pub fn raises_try_module() -> BirModule {
    let mut mb = ModuleBuilder::new("raises_try", FileId(0));
    let err_id = mb.add_enum(
        "MathErr",
        true,
        vec![("DivByZero", vec![])],
        vec![DeriveKind::Debug, DeriveKind::Clone, DeriveKind::PartialEq],
    );
    let err_ty = BirType::Enum {
        id: err_id,
        name: "MathErr".into(),
        type_args: Vec::new(),
    };

    // pub fn safe_div(a: i32, b: i32) -> i32 raises MathErr
    let div_id = mb.next_fn_id();
    let mut div_fn = mb
        .start_fn("safe_div", BirType::I32)
        .set_pub(true)
        .set_raises(err_ty.clone());
    let a = div_fn.add_param("a", BirType::I32, BorrowMode::Owned);
    let b = div_fn.add_param("b", BirType::I32, BorrowMode::Owned);
    let is_zero = expr_binary(
        BirBinOp::Eq,
        expr_copy(expr_local(b, BirType::I32)),
        expr_i32(0),
        BirType::Bool,
    );
    let raise_stmt = BirStmt::new(
        BirStmtKind::Raise(BirExpr::new(
            BirExprKind::EnumInit {
                enum_id: err_id,
                enum_name: "MathErr".into(),
                variant: "DivByZero".into(),
                type_args: Vec::new(),
                fields: vec![],
            },
            err_ty.clone(),
            Span::dummy(),
        )),
        Span::dummy(),
    );
    div_fn.stmt_if(is_zero, vec![raise_stmt], Vec::new());
    div_fn.stmt_return(Some(expr_binary(
        BirBinOp::Div,
        expr_copy(expr_local(a, BirType::I32)),
        expr_copy(expr_local(b, BirType::I32)),
        BirType::I32,
    )));
    mb.push_fn(div_fn.build());

    // pub fn compute() -> i32 raises MathErr { return safe_div(84, 2)? + 8 }
    let compute_id = mb.next_fn_id();
    let mut compute_fn = mb
        .start_fn("compute", BirType::I32)
        .set_pub(true)
        .set_raises(err_ty.clone());
    let try_div = BirExpr::new(
        BirExprKind::TryPropagate(Box::new(expr_call_fn(
            div_id,
            "safe_div",
            vec![expr_i32(84), expr_i32(2)],
            BirType::result(BirType::I32, err_ty.clone()),
        ))),
        BirType::I32,
        Span::dummy(),
    );
    compute_fn.stmt_return(Some(expr_binary(
        BirBinOp::Add,
        try_div,
        expr_i32(8),
        BirType::I32,
    )));
    mb.push_fn(compute_fn.build());

    // pub fn main() raises MathErr { print(compute()?) }
    let mut main_fn = mb
        .start_fn("main", BirType::Unit)
        .set_pub(true)
        .set_raises(err_ty.clone());
    let res = BirExpr::new(
        BirExprKind::TryPropagate(Box::new(expr_call_fn(
            compute_id,
            "compute",
            vec![],
            BirType::result(BirType::I32, err_ty),
        ))),
        BirType::I32,
        Span::dummy(),
    );
    main_fn.stmt_expr(expr_call_builtin("print", vec![res], BirType::Unit));
    mb.push_fn(main_fn.build());
    mb.build()
}

/// Builds a concurrency fixture using `Arc<Mutex<i32>>` + `spawn`.
pub fn arc_mutex_spawn_module() -> BirModule {
    let mut mb = ModuleBuilder::new("arc_mutex_spawn", FileId(0));
    let mut main_fn = mb.start_fn("main", BirType::Unit).set_pub(true);
    let shared_ty = BirType::smart_ptr(SmartPtrKind::ArcMutex, BirType::I32);
    let counter = main_fn.add_local("counter", shared_ty.clone(), false);
    main_fn.stmt_let(
        counter,
        BirExpr::new(
            BirExprKind::WrapPtr {
                kind: SmartPtrKind::ArcMutex,
                expr: Box::new(expr_i32(10)),
                implicit: true,
            },
            shared_ty.clone(),
            Span::dummy(),
        ),
    );
    main_fn.push_stmt(BirStmt::new(
        BirStmtKind::Spawn {
            captured: vec![counter],
            body: vec![BirStmt::new(
                BirStmtKind::AugAssign {
                    target: BirPlace::Deref(Box::new(BirPlace::Local(counter))),
                    op: BirBinOp::Add,
                    value: expr_i32(32),
                },
                Span::dummy(),
            )],
        },
        Span::dummy(),
    ));
    let read_val = BirExpr::new(
        BirExprKind::UnwrapPtr {
            kind: SmartPtrKind::ArcMutex,
            expr: Box::new(expr_local(counter, shared_ty)),
            mutable: false,
        },
        BirType::I32,
        Span::dummy(),
    );
    main_fn.stmt_expr(expr_call_builtin("print", vec![read_val], BirType::Unit));
    mb.push_fn(main_fn.build());
    mb.build()
}

/// Builds a rich fixture testing `const`, generics with `TraitBound`, lists, dicts, `for`,
/// `//`, `**`, f-strings, `with` scope, `unsafe`, and `InlineRust`.
pub fn kitchen_sink_module() -> BirModule {
    let mut mb = ModuleBuilder::new("kitchen_sink", FileId(0));

    // Generic function: pub fn add_vals[T: Add<Output = T>](a: T, b: T) -> T
    let add_id = mb.next_fn_id();
    let t_id = TypeParamId(0);
    let t_ty = BirType::TypeParam {
        id: t_id,
        name: "T".into(),
    };
    let mut add_fn = mb.start_fn("add_vals", t_ty.clone()).set_pub(true);
    add_fn.add_generic(GenericParam {
        id: t_id,
        name: "T".into(),
        bounds: vec![TraitBound::simple("Add<Output = T>")],
    });
    let a = add_fn.add_param("a", t_ty.clone(), BorrowMode::Owned);
    let b = add_fn.add_param("b", t_ty.clone(), BorrowMode::Owned);
    add_fn.stmt_return(Some(expr_binary(
        BirBinOp::Add,
        expr_move(expr_local(a, t_ty.clone())),
        expr_move(expr_local(b, t_ty.clone())),
        t_ty,
    )));
    mb.push_fn(add_fn.build());

    let mut main_fn = mb.start_fn("main", BirType::Unit).set_pub(true);
    // List + checked indexing + for loop
    let xs = main_fn.add_local("xs", BirType::list(BirType::I32), false);
    main_fn.stmt_let(
        xs,
        BirExpr::new(
            BirExprKind::List(vec![expr_i32(2), expr_i32(3), expr_i32(5)]),
            BirType::list(BirType::I32),
            Span::new(FileId(0), 10, 25),
        ),
    );
    let sum = main_fn.add_local("sum", BirType::I32, true);
    main_fn.stmt_let(sum, expr_i32(0));
    let item = main_fn.add_local("item", BirType::I32, false);
    main_fn.push_stmt(BirStmt::new(
        BirStmtKind::For {
            binding: item,
            iter: expr_local(xs, BirType::list(BirType::I32)),
            by_ref: BorrowMode::SharedRef,
            body: vec![BirStmt::new(
                BirStmtKind::AugAssign {
                    target: BirPlace::Local(sum),
                    op: BirBinOp::Add,
                    value: expr_copy(expr_local(item, BirType::I32)),
                },
                Span::dummy(),
            )],
        },
        Span::new(FileId(0), 30, 60),
    ));

    // Floor div & Pow & generic call
    let pow_val = expr_binary(BirBinOp::Pow, expr_i32(2), expr_i32(4), BirType::I32); // 16
    let fdiv_val = expr_binary(BirBinOp::FloorDiv, expr_i32(-7), expr_i32(2), BirType::I32); // -4
    let combined = expr_call_fn(add_id, "add_vals", vec![pow_val, fdiv_val], BirType::I32); // 12

    // F-string
    let formatted = BirExpr::new(
        BirExprKind::Format {
            parts: vec![
                BirFormatPart::Literal("sum=".into()),
                BirFormatPart::Expr {
                    expr: expr_copy(expr_local(sum, BirType::I32)),
                    spec: None,
                },
                BirFormatPart::Literal(", combined=".into()),
                BirFormatPart::Expr {
                    expr: combined,
                    spec: None,
                },
                BirFormatPart::Literal(", len=".into()),
                BirFormatPart::Expr {
                    expr: expr_call_builtin(
                        "len",
                        vec![expr_borrow(expr_local(xs, BirType::list(BirType::I32)))],
                        BirType::I32,
                    ),
                    spec: None,
                },
            ],
        },
        BirType::Str,
        Span::new(FileId(0), 70, 110),
    );
    main_fn.stmt_expr(expr_call_builtin("print", vec![formatted], BirType::Unit));

    // Dict literal + lookup
    let d_ty = BirType::dict(BirType::Str, BirType::I32);
    let d = main_fn.add_local("d", d_ty.clone(), false);
    main_fn.stmt_let(
        d,
        BirExpr::new(
            BirExprKind::Dict(vec![(expr_str("answer"), expr_i32(42))]),
            d_ty.clone(),
            Span::dummy(),
        ),
    );
    let lookup = BirExpr::new(
        BirExprKind::Index {
            base: Box::new(expr_local(d, d_ty)),
            index: Box::new(expr_str("answer")),
        },
        BirType::I32,
        Span::dummy(),
    );
    main_fn.stmt_expr(expr_call_builtin("print", vec![lookup], BirType::Unit));

    // WithScope + InlineRust
    let res_local = main_fn.add_local("res", BirType::I32, false);
    main_fn.push_stmt(BirStmt::new(
        BirStmtKind::WithScope {
            binding: Some(res_local),
            resource: expr_i32(99),
            body: vec![BirStmt::new(
                BirStmtKind::Expr(expr_call_builtin(
                    "print",
                    vec![expr_copy(expr_local(res_local, BirType::I32))],
                    BirType::Unit,
                )),
                Span::dummy(),
            )],
        },
        Span::dummy(),
    ));

    mb.push_fn(main_fn.build());

    let mut module = mb.build();
    module.consts.push(BirConst {
        name: "GREETING".into(),
        is_pub: true,
        ty: BirType::Str,
        value: expr_str("bonjour"),
        span: Span::new(FileId(0), 0, 9),
    });
    module
}

/// Builds a fixture exercising `.len()` method calls on `&str` and `Vec<String>` returning `i32`.
pub fn method_len_i32_module() -> BirModule {
    let mut mb = ModuleBuilder::new("method_len_i32", FileId(0));

    let str_len_id = mb.next_fn_id();
    let mut str_len_fn = mb.start_fn("str_len", BirType::I32).set_pub(true);
    let s = str_len_fn.add_param("s", BirType::Str, BorrowMode::SharedRef);
    str_len_fn.stmt_return(Some(BirExpr::new(
        BirExprKind::Call {
            callee: BirCallee::Method {
                receiver: Box::new(expr_local(
                    s,
                    BirType::borrowed(BorrowMode::SharedRef, BirType::Str),
                )),
                name: "len".into(),
            },
            type_args: Vec::new(),
            args: Vec::new(),
        },
        BirType::I32,
        Span::dummy(),
    )));
    mb.push_fn(str_len_fn.build());

    let mut main_fn = mb.start_fn("main", BirType::Unit).set_pub(true);
    let names = main_fn.add_local("names", BirType::list(BirType::Str), false);
    main_fn.stmt_let(
        names,
        BirExpr::new(
            BirExprKind::List(vec![expr_str("alpha"), expr_str("beta")]),
            BirType::list(BirType::Str),
            Span::dummy(),
        ),
    );
    let total = main_fn.add_local("total", BirType::I32, true);
    main_fn.stmt_let(total, expr_i32(0));
    let n = main_fn.add_local("n", BirType::Str, false);
    main_fn.push_stmt(BirStmt::new(
        BirStmtKind::For {
            binding: n,
            iter: expr_local(names, BirType::list(BirType::Str)),
            by_ref: BorrowMode::SharedRef,
            body: vec![BirStmt::new(
                BirStmtKind::AugAssign {
                    target: BirPlace::Local(total),
                    op: BirBinOp::Add,
                    value: BirExpr::new(
                        BirExprKind::Call {
                            callee: BirCallee::Method {
                                receiver: Box::new(expr_local(n, BirType::Str)),
                                name: "len".into(),
                            },
                            type_args: Vec::new(),
                            args: Vec::new(),
                        },
                        BirType::I32,
                        Span::dummy(),
                    ),
                },
                Span::dummy(),
            )],
        },
        Span::dummy(),
    ));
    let count = main_fn.add_local("count", BirType::I32, false);
    main_fn.stmt_let(
        count,
        BirExpr::new(
            BirExprKind::Call {
                callee: BirCallee::Method {
                    receiver: Box::new(expr_local(names, BirType::list(BirType::Str))),
                    name: "len".into(),
                },
                type_args: Vec::new(),
                args: Vec::new(),
            },
            BirType::I32,
            Span::dummy(),
        ),
    );
    let word = main_fn.add_local("word", BirType::Str, false);
    main_fn.stmt_let(word, expr_str("baguette"));
    let word_len = expr_call_fn(
        str_len_id,
        "str_len",
        vec![expr_borrow(expr_local(word, BirType::Str))],
        BirType::I32,
    );
    main_fn.stmt_expr(expr_call_builtin(
        "print",
        vec![
            expr_copy(expr_local(total, BirType::I32)),
            expr_copy(expr_local(count, BirType::I32)),
            word_len,
        ],
        BirType::Unit,
    ));
    mb.push_fn(main_fn.build());
    mb.build()
}

/// Builds a `try`/`except` fixture using a `Result`-typed `BirExprKind::Block` IIFE closure
/// (matching `bag-lower::lower_try_stmt`), including an `enum Err` name-shadowing check and
/// mutating an outer local inside the `try:` block.
pub fn try_except_block_module() -> BirModule {
    let mut mb = ModuleBuilder::new("try_except_block", FileId(0));
    let err_id = mb.add_enum(
        "Err",
        true,
        vec![("Bad", vec![])],
        vec![DeriveKind::Debug, DeriveKind::Clone, DeriveKind::PartialEq],
    );
    let err_ty = BirType::Enum {
        id: err_id,
        name: "Err".into(),
        type_args: Vec::new(),
    };

    let bad_id = mb.next_fn_id();
    let mut bad_fn = mb
        .start_fn("bad", BirType::I32)
        .set_pub(true)
        .set_raises(err_ty.clone());
    bad_fn.push_stmt(BirStmt::new(
        BirStmtKind::Raise(BirExpr::new(
            BirExprKind::EnumInit {
                enum_id: err_id,
                enum_name: "Err".into(),
                variant: "Bad".into(),
                type_args: Vec::new(),
                fields: vec![],
            },
            err_ty.clone(),
            Span::dummy(),
        )),
        Span::dummy(),
    ));
    mb.push_fn(bad_fn.build());

    let mut main_fn = mb.start_fn("main", BirType::Unit).set_pub(true);
    let flag = main_fn.add_local("flag", BirType::I32, true);
    main_fn.stmt_let(flag, expr_i32(0));
    let res_ty = BirType::result(BirType::Unit, err_ty.clone());
    let try_block = BirExpr::new(
        BirExprKind::Block {
            stmts: vec![
                BirStmt::new(
                    BirStmtKind::Assign {
                        target: BirPlace::Local(flag),
                        value: expr_i32(1),
                    },
                    Span::dummy(),
                ),
                BirStmt::new(
                    BirStmtKind::Expr(BirExpr::new(
                        BirExprKind::TryPropagate(Box::new(expr_call_fn(
                            bad_id,
                            "bad",
                            vec![],
                            BirType::result(BirType::I32, err_ty),
                        ))),
                        BirType::I32,
                        Span::dummy(),
                    )),
                    Span::dummy(),
                ),
            ],
            tail: Some(Box::new(BirExpr::new(
                BirExprKind::Ok(Box::new(BirExpr::new(
                    BirExprKind::Lit(BirLit::Unit),
                    BirType::Unit,
                    Span::dummy(),
                ))),
                res_ty.clone(),
                Span::dummy(),
            ))),
        },
        res_ty,
        Span::dummy(),
    );
    main_fn.push_stmt(BirStmt::new(
        BirStmtKind::Match {
            scrutinee: try_block,
            arms: vec![
                BirMatchArm {
                    pattern: BirPattern::Variant {
                        enum_name: "Result".into(),
                        variant: "Ok".into(),
                        fields: vec![(None, BirPattern::Wildcard)],
                    },
                    guard: None,
                    body: Vec::new(),
                    span: Span::dummy(),
                },
                BirMatchArm {
                    pattern: BirPattern::Variant {
                        enum_name: "Result".into(),
                        variant: "Err".into(),
                        fields: vec![(None, BirPattern::Wildcard)],
                    },
                    guard: None,
                    body: vec![BirStmt::new(
                        BirStmtKind::Expr(expr_call_builtin(
                            "print",
                            vec![expr_str("caught")],
                            BirType::Unit,
                        )),
                        Span::dummy(),
                    )],
                    span: Span::dummy(),
                },
            ],
        },
        Span::dummy(),
    ));
    main_fn.stmt_expr(expr_call_builtin(
        "print",
        vec![expr_copy(expr_local(flag, BirType::I32))],
        BirType::Unit,
    ));
    mb.push_fn(main_fn.build());
    mb.build()
}

#[cfg(test)]
mod tests {
    use super::*;
    use bag_bir::{pretty_print, BagiInterface};

    #[test]
    fn hello_bir_pretty_print_is_deterministic() {
        let module = hello_module();
        let expected = "\
module hello {
  pub fn main() -> () {
    @builtin::print(\"hello, baguette!\");
  }
}
";
        assert_eq!(pretty_print(&module), expected);

        let bagi = BagiInterface::from_module(&module).to_string();
        assert_eq!(
            bagi,
            "# bag interface v0.1 — module hello\npub def main() -> ()\n"
        );
    }

    #[test]
    fn fib_bir_pretty_print_is_deterministic() {
        let module = fib_module();
        let expected = "\
module fib {
  pub fn fib(_0/n: i32) -> i32 {
    if (copy(_0) <= 1) {
      return copy(_0);
    }
    return (fib((copy(_0) - 1)) + fib((copy(_0) - 2)));
  }
  pub fn main() -> () {
    @builtin::print(fib(10));
  }
}
";
        assert_eq!(pretty_print(&module), expected);

        let bagi = BagiInterface::from_module(&module).to_string();
        assert!(bagi.contains("pub def fib(n: i32) -> i32"));
        assert!(bagi.contains("pub def main() -> ()"));
    }
}
