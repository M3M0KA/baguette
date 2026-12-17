//! Comprehensive unit & end-to-end integration tests for `bag-codegen-llvm`.

use std::path::Path;

use bag_bir::builder::*;
use bag_bir::{
    BirBinOp, BirExpr, BirExprKind, BirFormatPart, BirLit, BirPlace, BirStmt, BirStmtKind, BirType,
    BirUnaryOp, BorrowMode,
};
use bag_codegen_llvm::{
    compile_ir_to_native, discover_llvm_tools, emit_llvm_ir, verify_llvm_ir, LlvmCodegenOptions,
    NativeCompileError,
};
use bag_diag::DiagnosticBag;
use bag_ownership::OwnershipConfig;
use bag_span::{FileId, SourceMap, Span};

/// Compiles a `.bag` source string through the entire Baguette frontend + ownership pass
/// and then emits + verifies LLVM IR directly from BIR.
fn compile_bag_to_llvm(
    name: &str,
    source: &str,
    opts: &LlvmCodegenOptions,
) -> bag_codegen_llvm::LlvmCodegenOutput {
    let mut sources = SourceMap::new();
    let file_id = sources.add_file(name, source);
    let mut diags = DiagnosticBag::new();

    let lex_out = bag_lexer::lex(file_id, source, &mut diags);
    let parse_out = bag_parser::parse(file_id, source, &lex_out.tokens, &mut diags);
    let resolved = bag_resolve::resolve(&parse_out.arena, &parse_out.module, &mut diags);
    let typed = bag_types::typecheck(&parse_out.arena, &parse_out.module, &resolved, &mut diags);
    assert!(
        !diags.has_errors(),
        "frontend failed:\n{}",
        diags.render_all(&sources)
    );

    let mut bir = bag_lower::lower(
        name,
        &parse_out.arena,
        &parse_out.module,
        &resolved,
        &typed,
        &mut diags,
    );
    bag_ownership::analyze(&mut bir, &OwnershipConfig { strict: false }, &mut diags);
    assert!(
        !diags.has_errors(),
        "lower/ownership failed:\n{}",
        diags.render_all(&sources)
    );

    emit_llvm_ir(&bir, opts)
}

#[test]
fn emits_and_verifies_hello_module() {
    let module = bag_bir_fixtures::hello_module();
    let opts = LlvmCodegenOptions {
        target_triple: Some("x86_64-pc-windows-msvc".into()),
        opt_level: 2,
        emit_comments: true,
    };
    let out = emit_llvm_ir(&module, &opts);
    assert!(!out.diagnostics.has_errors());
    verify_llvm_ir(&out.ir).unwrap_or_else(|e| panic!("invalid IR:\n{}\nerrors: {e:?}", out.ir));

    assert!(out
        .ir
        .contains("target triple = \"x86_64-pc-windows-msvc\""));
    assert!(out.ir.contains("target datalayout = \"e-m:w-"));
    assert!(out.ir.contains("c\"hello, baguette!\\00\""));
    assert!(out.ir.contains("declare i32 @printf(ptr, ...)"));
    assert!(out.ir.contains("define i32 @main()"));
    assert!(out.ir.contains("@printf("));
    assert!(out.ir.contains("ret i32 0"));
    assert!(out.ir.contains("attributes #0 = { nounwind }"));
}

#[test]
fn emits_and_verifies_recursive_fib() {
    let module = bag_bir_fixtures::fib_module();
    let opts = LlvmCodegenOptions::default();
    let out = emit_llvm_ir(&module, &opts);
    assert!(!out.diagnostics.has_errors());
    verify_llvm_ir(&out.ir).unwrap_or_else(|e| panic!("invalid IR:\n{}\nerrors: {e:?}", out.ir));

    assert!(out.ir.contains("define i32 @fib(i32 %n)"));
    assert!(out.ir.contains("icmp sle i32"));
    assert!(out.ir.contains("br i1 "));
    assert!(out.ir.contains("call i32 @fib(i32 "));
    assert!(out.ir.contains("add i32 "));
    assert!(out.ir.contains("c\"%d\\0A\\00\""));
    assert!(out.ir.contains("@printf("));
    assert!(out
        .ir
        .contains("attributes #0 = { nounwind noinline optnone }"));
}

#[test]
fn emits_and_verifies_arithmetic_floats_and_short_circuit_bools() {
    let mut mb = ModuleBuilder::new("math_logic", FileId(0));

    // def compute(a: f64, b: f64, flag: bool, x: i64) -> f64
    let mut f = mb.start_fn("compute", BirType::F64).set_pub(true);
    let a = f.add_param("a", BirType::F64, BorrowMode::Owned);
    let b = f.add_param("b", BirType::F64, BorrowMode::Owned);
    let flag = f.add_param("flag", BirType::Bool, BorrowMode::Owned);
    let x = f.add_param("x", BirType::I64, BorrowMode::Owned);

    // short-circuit: flag && (x > 0) || !flag
    let x_pos = expr_binary(
        BirBinOp::Gt,
        expr_local(x, BirType::I64),
        BirExpr::new(
            BirExprKind::Lit(BirLit::Int(0)),
            BirType::I64,
            Span::dummy(),
        ),
        BirType::Bool,
    );
    let and_expr = expr_binary(
        BirBinOp::And,
        expr_local(flag, BirType::Bool),
        x_pos,
        BirType::Bool,
    );
    let not_flag = BirExpr::new(
        BirExprKind::Unary {
            op: BirUnaryOp::Not,
            operand: Box::new(expr_local(flag, BirType::Bool)),
        },
        BirType::Bool,
        Span::dummy(),
    );
    let cond = expr_binary(BirBinOp::Or, and_expr, not_flag, BirType::Bool);

    // -(a * b + sqrt(a))
    let mul = expr_binary(
        BirBinOp::Mul,
        expr_local(a, BirType::F64),
        expr_local(b, BirType::F64),
        BirType::F64,
    );
    let sq = expr_call_builtin("sqrt", vec![expr_local(a, BirType::F64)], BirType::F64);
    let sum = expr_binary(BirBinOp::Add, mul, sq, BirType::F64);
    let neg_sum = BirExpr::new(
        BirExprKind::Unary {
            op: BirUnaryOp::Neg,
            operand: Box::new(sum),
        },
        BirType::F64,
        Span::dummy(),
    );

    let result = BirExpr::new(
        BirExprKind::IfExpr {
            cond: Box::new(cond),
            then_expr: Box::new(neg_sum),
            else_expr: Box::new(expr_binary(
                BirBinOp::Div,
                expr_local(a, BirType::F64),
                expr_local(b, BirType::F64),
                BirType::F64,
            )),
        },
        BirType::F64,
        Span::dummy(),
    );
    f.stmt_return(Some(result));
    mb.push_fn(f.build());

    let out = emit_llvm_ir(&mb.build(), &LlvmCodegenOptions::default());
    assert!(!out.diagnostics.has_errors());
    verify_llvm_ir(&out.ir).unwrap_or_else(|e| panic!("invalid IR:\n{}\nerrors: {e:?}", out.ir));

    assert!(out
        .ir
        .contains("define double @compute(double %a, double %b, i1 %flag, i64 %x)"));
    assert!(out.ir.contains("phi i1 [ false, %"));
    assert!(out.ir.contains("phi i1 [ true, %"));
    assert!(out.ir.contains("xor i1 "));
    assert!(out.ir.contains("fmul double"));
    assert!(out.ir.contains("fadd double"));
    assert!(out.ir.contains("fneg double"));
    assert!(out.ir.contains("fdiv double"));
    assert!(out.ir.contains("declare double @llvm.sqrt.f64(double)"));
    assert!(out.ir.contains("phi double ["));
}

#[test]
fn emits_and_verifies_while_and_for_with_break_continue() {
    let mut mb = ModuleBuilder::new("loops", FileId(0));
    let mut f = mb.start_fn("sum_loops", BirType::I32).set_pub(true);
    let n = f.add_param("n", BirType::I32, BorrowMode::Owned);
    let acc = f.add_local("acc", BirType::I32, true);
    let i = f.add_local("i", BirType::I32, true);
    let k = f.add_local("k", BirType::I32, false);

    f.stmt_let(acc, expr_i32(0));
    f.stmt_let(i, expr_i32(0));

    // while i < n:
    //   i += 1
    //   if i == 2: continue
    //   if i == 8: break
    //   acc += i
    f.push_stmt(BirStmt::new(
        BirStmtKind::While {
            cond: expr_binary(
                BirBinOp::Lt,
                expr_local(i, BirType::I32),
                expr_local(n, BirType::I32),
                BirType::Bool,
            ),
            body: vec![
                BirStmt::new(
                    BirStmtKind::AugAssign {
                        target: BirPlace::Local(i),
                        op: BirBinOp::Add,
                        value: expr_i32(1),
                    },
                    Span::dummy(),
                ),
                BirStmt::new(
                    BirStmtKind::If {
                        cond: expr_binary(
                            BirBinOp::Eq,
                            expr_local(i, BirType::I32),
                            expr_i32(2),
                            BirType::Bool,
                        ),
                        then_body: vec![BirStmt::new(BirStmtKind::Continue, Span::dummy())],
                        else_body: Vec::new(),
                    },
                    Span::dummy(),
                ),
                BirStmt::new(
                    BirStmtKind::If {
                        cond: expr_binary(
                            BirBinOp::Eq,
                            expr_local(i, BirType::I32),
                            expr_i32(8),
                            BirType::Bool,
                        ),
                        then_body: vec![BirStmt::new(BirStmtKind::Break, Span::dummy())],
                        else_body: Vec::new(),
                    },
                    Span::dummy(),
                ),
                BirStmt::new(
                    BirStmtKind::AugAssign {
                        target: BirPlace::Local(acc),
                        op: BirBinOp::Add,
                        value: expr_local(i, BirType::I32),
                    },
                    Span::dummy(),
                ),
            ],
        },
        Span::dummy(),
    ));

    // for k in 0..n:
    //   acc += k
    f.push_stmt(BirStmt::new(
        BirStmtKind::For {
            binding: k,
            iter: BirExpr::new(
                BirExprKind::Range {
                    start: Some(Box::new(expr_i32(0))),
                    end: Some(Box::new(expr_local(n, BirType::I32))),
                    inclusive: false,
                },
                BirType::I32,
                Span::dummy(),
            ),
            by_ref: BorrowMode::Owned,
            body: vec![BirStmt::new(
                BirStmtKind::AugAssign {
                    target: BirPlace::Local(acc),
                    op: BirBinOp::Add,
                    value: expr_local(k, BirType::I32),
                },
                Span::dummy(),
            )],
        },
        Span::dummy(),
    ));

    f.stmt_return(Some(expr_local(acc, BirType::I32)));
    mb.push_fn(f.build());

    let out = emit_llvm_ir(&mb.build(), &LlvmCodegenOptions::default());
    assert!(!out.diagnostics.has_errors());
    verify_llvm_ir(&out.ir).unwrap_or_else(|e| panic!("invalid IR:\n{}\nerrors: {e:?}", out.ir));

    assert!(out.ir.contains("while.cond."));
    assert!(out.ir.contains("while.body."));
    assert!(out.ir.contains("while.end."));
    assert!(out.ir.contains("for.cond."));
    assert!(out.ir.contains("for.body."));
    assert!(out.ir.contains("for.step."));
    assert!(out.ir.contains("for.end."));
}

#[test]
fn emits_and_verifies_structs_and_methods() {
    let module = bag_bir_fixtures::struct_methods_module();
    let out = emit_llvm_ir(&module, &LlvmCodegenOptions::default());
    assert!(!out.diagnostics.has_errors());
    verify_llvm_ir(&out.ir).unwrap_or_else(|e| panic!("invalid IR:\n{}\nerrors: {e:?}", out.ir));

    assert!(out.ir.contains("%struct.Counter = type { i32 }"));
    assert!(out
        .ir
        .contains("define void @Counter__inc(ptr nonnull %self, i32 %delta)"));
    assert!(out
        .ir
        .contains("define i32 @Counter__get(ptr readonly nonnull %self)"));
    // Methods must not be duplicated.
    assert_eq!(out.ir.matches("@Counter__inc(").count(), 2); // 1 define + 1 call
    assert_eq!(out.ir.matches("@Counter__get(").count(), 2); // 1 define + 1 call
    assert!(out
        .ir
        .contains("getelementptr inbounds %struct.Counter, ptr"));
}

#[test]
fn emits_and_verifies_enums_and_switch_match() {
    let module = bag_bir_fixtures::enum_match_module();
    let out = emit_llvm_ir(&module, &LlvmCodegenOptions::default());
    assert!(!out.diagnostics.has_errors());
    verify_llvm_ir(&out.ir).unwrap_or_else(|e| panic!("invalid IR:\n{}\nerrors: {e:?}", out.ir));

    assert!(out.ir.contains("%enum.Shape = type { i32, [8 x i8] }"));
    assert!(out.ir.contains("%enum.Shape.Rect = type { i32, i32 }"));
    assert!(out.ir.contains("%enum.Shape.Square = type { i32 }"));
    assert!(out.ir.contains("switch i32 "));
    assert!(out.ir.contains("mul i32 "));
}

#[test]
fn emits_and_verifies_raises_result_and_try_propagate() {
    let module = bag_bir_fixtures::raises_try_module();
    let out = emit_llvm_ir(&module, &LlvmCodegenOptions::default());
    assert!(!out.diagnostics.has_errors());
    verify_llvm_ir(&out.ir).unwrap_or_else(|e| panic!("invalid IR:\n{}\nerrors: {e:?}", out.ir));

    assert!(out.ir.contains("%enum.MathErr = type { i32 }"));
    assert!(out
        .ir
        .contains("define { i1, i32, %enum.MathErr } @safe_div(i32 %a, i32 %b)"));
    assert!(out
        .ir
        .contains("define { i1, i32, %enum.MathErr } @compute()"));
    assert!(out.ir.contains("try.ok."));
    assert!(out.ir.contains("try.err."));
    assert!(out.ir.contains("ret i32 1"));
}

#[test]
fn emits_and_verifies_recursive_box_struct_and_option() {
    let module = bag_bir_fixtures::recursive_box_list_module();
    let out = emit_llvm_ir(&module, &LlvmCodegenOptions::default());
    assert!(!out.diagnostics.has_errors());
    verify_llvm_ir(&out.ir).unwrap_or_else(|e| panic!("invalid IR:\n{}\nerrors: {e:?}", out.ir));

    assert!(out.ir.contains("%struct.Node = type { i32, { i1, ptr } }"));
    assert!(out.ir.contains("declare ptr @malloc(i64)"));
    assert!(out.ir.contains("call ptr @malloc("));
    assert!(out
        .ir
        .contains("define i32 @sum_list(ptr readonly nonnull %node)"));
    assert!(out.ir.contains("match.some."));
    assert!(out.ir.contains("match.none."));
}

#[test]
fn emits_and_verifies_all_remaining_bir_fixtures() {
    let fixtures = [
        ("auto_clone", bag_bir_fixtures::auto_clone_module()),
        (
            "arc_mutex_spawn",
            bag_bir_fixtures::arc_mutex_spawn_module(),
        ),
        ("kitchen_sink", bag_bir_fixtures::kitchen_sink_module()),
        ("method_len_i32", bag_bir_fixtures::method_len_i32_module()),
        (
            "try_except_block",
            bag_bir_fixtures::try_except_block_module(),
        ),
    ];

    for (name, module) in fixtures {
        let out = emit_llvm_ir(
            &module,
            &LlvmCodegenOptions {
                target_triple: None,
                opt_level: 2,
                emit_comments: true,
            },
        );
        assert!(
            !out.diagnostics.has_errors(),
            "fixture `{name}` emitted unexpected errors: {:?}",
            out.diagnostics.diagnostics()
        );
        verify_llvm_ir(&out.ir).unwrap_or_else(|errs| {
            panic!(
                "fixture `{name}` failed IR verification:\n{}\nerrors: {errs:?}",
                out.ir
            )
        });
    }
}

#[test]
fn end_to_end_bag_source_to_verified_llvm_ir() {
    let src = r#"
struct Point:
    x: f64
    y: f64

    def norm_sq(self) -> f64:
        return self.x * self.x + self.y * self.y

def fact(n: int) -> int:
    if n <= 1:
        return 1
    return n * fact(n - 1)

def main():
    p = Point(x=3.0, y=4.0)
    print(p.norm_sq())
    print(fact(6))
"#;

    let out = compile_bag_to_llvm(
        "e2e_demo",
        src,
        &LlvmCodegenOptions {
            target_triple: Some("x86_64-unknown-linux-gnu".into()),
            opt_level: 3,
            emit_comments: true,
        },
    );
    assert!(!out.diagnostics.has_errors());
    verify_llvm_ir(&out.ir).unwrap_or_else(|e| panic!("invalid IR:\n{}\nerrors: {e:?}", out.ir));

    assert!(out
        .ir
        .contains("target triple = \"x86_64-unknown-linux-gnu\""));
    assert!(out.ir.contains("%struct.Point = type { double, double }"));
    assert!(out.ir.contains("@Point__norm_sq("));
    assert!(out.ir.contains("define i32 @fact(i32 %n)"));
    assert!(out.ir.contains("fmul double"));
    assert!(out.ir.contains("fadd double"));
    assert!(out.ir.contains("mul i32"));
    assert!(out.ir.contains("@printf("));
}

// Negative tests for verify_llvm_ir

#[test]
fn verifier_catches_missing_terminator() {
    let bad_ir = r#"
define i32 @broken(i32 %x) {
entry:
  %t0 = add i32 %x, 1
}
"#;
    let errs = verify_llvm_ir(bad_ir).expect_err("expected verifier to reject missing terminator");
    assert!(
        errs.iter()
            .any(|e| e.contains("does not end with a terminator")),
        "unexpected errors: {errs:?}"
    );
}

#[test]
fn verifier_catches_duplicate_ssa_register() {
    let bad_ir = r#"
define i32 @dup_reg(i32 %x) {
entry:
  %t0 = add i32 %x, 1
  %t0 = add i32 %x, 2
  ret i32 %t0
}
"#;
    let errs = verify_llvm_ir(bad_ir).expect_err("expected verifier to reject duplicate SSA reg");
    assert!(
        errs.iter()
            .any(|e| e.contains("duplicate SSA register definition `%t0`")),
        "unexpected errors: {errs:?}"
    );
}

#[test]
fn verifier_catches_undefined_branch_label() {
    let bad_ir = r#"
define void @bad_branch(i1 %c) {
entry:
  br i1 %c, label %exists, label %ghost
exists:
  ret void
}
"#;
    let errs = verify_llvm_ir(bad_ir).expect_err("expected verifier to reject undefined label");
    assert!(
        errs.iter().any(|e| e.contains("undefined label `%ghost`")),
        "unexpected errors: {errs:?}"
    );
}

#[test]
fn verifier_catches_undefined_callee_symbol() {
    let bad_ir = r#"
define i32 @caller() {
entry:
  %t0 = call i32 @does_not_exist(i32 42)
  ret i32 %t0
}
"#;
    let errs = verify_llvm_ir(bad_ir).expect_err("expected verifier to reject undefined callee");
    assert!(
        errs.iter()
            .any(|e| e.contains("undefined global symbol `@does_not_exist`")),
        "unexpected errors: {errs:?}"
    );
}

#[test]
fn verifier_catches_undefined_named_type_and_unclosed_fn() {
    let bad_type_ir = r#"
define void @bad_ty() {
entry:
  %p = alloca %struct.Missing, align 8
  ret void
}
"#;
    let errs = verify_llvm_ir(bad_type_ir).expect_err("expected undefined type error");
    assert!(
        errs.iter()
            .any(|e| e.contains("undefined named type `%struct.Missing`")),
        "unexpected errors: {errs:?}"
    );

    let unclosed_ir = r#"
define void @unclosed() {
entry:
  ret void
"#;
    let errs2 = verify_llvm_ir(unclosed_ir).expect_err("expected unclosed function error");
    assert!(
        errs2.iter().any(|e| e.contains("unclosed function body")),
        "unexpected errors: {errs2:?}"
    );
}

#[test]
fn native_toolchain_discovery_and_graceful_error_on_missing_or_invalid_ir() {
    let _tools = discover_llvm_tools();

    // Invalid IR is always caught before touching native tools.
    let test_out = format!("target/test_out{}", std::env::consts::EXE_SUFFIX);
    let err = compile_ir_to_native(
        "define void @f() {\nentry:\n}\n",
        Path::new(&test_out),
        &LlvmCodegenOptions::default(),
    )
    .expect_err("invalid IR should fail");
    assert!(matches!(err, NativeCompileError::InvalidIr(_)));

    // Valid IR either compiles (if clang exists) or reports MissingToolchain with instructions.
    let hello = emit_llvm_ir(
        &bag_bir_fixtures::hello_module(),
        &LlvmCodegenOptions::default(),
    );
    if discover_llvm_tools().clang.is_none() {
        let hello_out = format!("target/hello{}", std::env::consts::EXE_SUFFIX);
        let res = compile_ir_to_native(
            &hello.ir,
            Path::new(&hello_out),
            &LlvmCodegenOptions {
                target_triple: None,
                opt_level: 2,
                emit_comments: false,
            },
        );
        match res {
            Err(NativeCompileError::MissingToolchain { ir_hint, .. }) => {
                assert!(ir_hint.contains("opt -O2"));
                assert!(ir_hint.contains("clang -O2"));
            }
            other => panic!("expected MissingToolchain when clang absent, got: {other:?}"),
        }
    }
}

#[test]
fn deduplicates_string_pool_and_lowers_module_consts() {
    let mut mb = ModuleBuilder::new("consts_strings", FileId(0));
    let mut main_fn = mb.start_fn("main", BirType::Unit).set_pub(true);
    main_fn.stmt_expr(expr_call_builtin(
        "print",
        vec![expr_str("same")],
        BirType::Unit,
    ));
    main_fn.stmt_expr(expr_call_builtin(
        "print",
        vec![expr_str("same")],
        BirType::Unit,
    ));
    mb.push_fn(main_fn.build());

    let mut module = mb.build();
    module.consts.push(bag_bir::BirConst {
        name: "ANSWER".into(),
        is_pub: true,
        ty: BirType::I32,
        value: expr_i32(42),
        span: Span::dummy(),
    });
    module.consts.push(bag_bir::BirConst {
        name: "PI".into(),
        is_pub: false,
        ty: BirType::F64,
        value: BirExpr::new(
            BirExprKind::Lit(BirLit::Float(3.5)),
            BirType::F64,
            Span::dummy(),
        ),
        span: Span::dummy(),
    });

    let out = emit_llvm_ir(&module, &LlvmCodegenOptions::default());
    assert!(!out.diagnostics.has_errors());
    verify_llvm_ir(&out.ir).unwrap_or_else(|e| panic!("invalid IR:\n{}\nerrors: {e:?}", out.ir));

    assert!(out.ir.contains("@ANSWER = constant i32 42"));
    assert!(out.ir.contains("@PI = internal constant double "));
    // Both `"same"` literals and both `"%s\n"` format strings must be deduplicated.
    assert_eq!(out.ir.matches("c\"same\\00\"").count(), 1);
    assert_eq!(out.ir.matches("c\"%s\\0A\\00\"").count(), 1);
}

#[test]
fn verifier_catches_inst_after_terminator_empty_bb_and_phi_label() {
    let after_term = r#"
define void @f() {
entry:
  ret void
  %x = add i32 1, 2
}
"#;
    let errs = verify_llvm_ir(after_term).expect_err("expected instruction after terminator error");
    assert!(errs
        .iter()
        .any(|e| e.contains("instruction after terminator")));

    let empty_bb = r#"
define void @f() {
entry:
next:
  ret void
}
"#;
    let errs2 = verify_llvm_ir(empty_bb).expect_err("expected empty basic block error");
    assert!(errs2.iter().any(|e| e.contains("is empty")));

    let bad_phi = r#"
define i32 @f(i1 %c) {
entry:
  br i1 %c, label %a, label %b
a:
  br label %merge
b:
  br label %merge
merge:
  %v = phi i32 [ 1, %a ], [ 2, %missing_pred ]
  ret i32 %v
}
"#;
    let errs3 = verify_llvm_ir(bad_phi).expect_err("expected undefined phi label error");
    assert!(errs3
        .iter()
        .any(|e| e.contains("undefined label `%missing_pred`")));
}

#[test]
fn end_to_end_braces_style_loops_and_enums_to_verified_llvm_ir() {
    let src = r#"
#! style: braces
enum Color {
    Red
    Green
    Blue
}

def code(c: Color) -> int {
    match c {
        Color.Red {
            return 1
        }
        Color.Green {
            return 2
        }
        Color.Blue {
            return 3
        }
    }
}

def main() {
    let total = 0
    for i in 0..5 {
        total += i
    }
    print(total)
    print(code(Color.Green))
}
"#;

    let out = compile_bag_to_llvm("braces_e2e", src, &LlvmCodegenOptions::default());
    assert!(!out.diagnostics.has_errors());
    verify_llvm_ir(&out.ir).unwrap_or_else(|e| panic!("invalid IR:\n{}\nerrors: {e:?}", out.ir));
    assert!(out.ir.contains("%enum.Color = type { i32 }"));
    assert!(out.ir.contains("switch i32 "));
    assert!(out.ir.contains("for.cond."));
}

static TEMP_DIR_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

struct TempDirGuard {
    path: std::path::PathBuf,
}

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let pid = std::process::id();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let seq = TEMP_DIR_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("{prefix}-{pid}-{nanos}-{seq}"));
        std::fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    fn path(&self) -> &std::path::Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[test]
fn linux_llvm_fallback_dir_scanning_and_tool_discovery() {
    use bag_codegen_llvm::{collect_linux_llvm_dirs, discover_llvm_tools_with};
    use std::fs;

    let guard = TempDirGuard::new("bag-llvm-linux-disc");
    let root = guard.path();
    let usr_lib = root.join("usr").join("lib");
    let llvm18_bin = usr_lib.join("llvm-18").join("bin");
    let llvm20_bin = usr_lib.join("llvm-20").join("bin");
    let usr_bin = root.join("usr").join("bin");
    fs::create_dir_all(&llvm18_bin).unwrap();
    fs::create_dir_all(&llvm20_bin).unwrap();
    fs::create_dir_all(&usr_bin).unwrap();

    let dirs = collect_linux_llvm_dirs(&usr_lib);
    assert_eq!(dirs, vec![llvm20_bin.clone(), llvm18_bin.clone()]);

    let suffix = std::env::consts::EXE_SUFFIX;
    let clang_20 = llvm20_bin.join(format!("clang{suffix}"));
    let opt_18 = llvm18_bin.join(format!("opt{suffix}"));
    let llc_usr = usr_bin.join(format!("llc{suffix}"));
    fs::write(&clang_20, b"stub").unwrap();
    fs::write(&opt_18, b"stub").unwrap();
    fs::write(&llc_usr, b"stub").unwrap();

    let mut fallbacks = dirs;
    fallbacks.push(usr_bin);

    let found = discover_llvm_tools_with(None, &fallbacks);
    assert_eq!(found.clang, Some(clang_20));
    assert_eq!(found.opt, Some(opt_18));
    assert_eq!(found.llc, Some(llc_usr));
}

fn compile_verified(name: &str, src: &str) -> String {
    let out = compile_bag_to_llvm(name, src, &LlvmCodegenOptions::default());
    assert!(!out.diagnostics.has_errors());
    verify_llvm_ir(&out.ir).unwrap_or_else(|e| panic!("invalid IR:\n{}\nerrors: {e:?}", out.ir));
    out.ir
}

/// Builds `ir` natively and runs it. Returns `None` when clang is unavailable.
fn build_and_run(ir: &str, name: &str) -> Option<std::process::Output> {
    discover_llvm_tools().clang.as_ref()?;
    let guard = TempDirGuard::new(name);
    let exe = guard
        .path()
        .join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    let opts = LlvmCodegenOptions {
        opt_level: 0,
        ..LlvmCodegenOptions::default()
    };
    compile_ir_to_native(ir, &exe, &opts).expect("native compile");
    Some(
        std::process::Command::new(&exe)
            .output()
            .expect("run binary"),
    )
}

#[test]
fn verifies_list_indexing_bounds_check() {
    let ir = compile_verified(
        "list_index_e2e",
        "def main() {\n    let xs = [1, 2, 3]\n    let x = xs[0]\n    print(x)\n}\n",
    );
    assert!(
        ir.contains("extractvalue %struct.BagList") || ir.contains("i32 0, i32 1"),
        "len field must be loaded"
    );
    assert!(ir.contains("icmp ult i64"));
    assert!(ir.contains("idx.oob."));
    assert!(ir.contains("call void @abort()"));
    assert!(ir.contains("declare void @abort()"));
    assert!(ir.contains("unreachable"));
}

#[test]
fn list_index_place_assignment_is_bounds_checked() {
    let ir = compile_verified(
        "list_index_place",
        "def main() {\n    let xs = [1, 2, 3]\n    xs[1] = 9\n    print(xs[1])\n}\n",
    );
    assert!(ir.matches("icmp ult i64").count() >= 2);
}

#[test]
fn list_index_oob_traps_at_runtime() {
    let ok = compile_verified(
        "list_ok",
        "def main() {\n    let xs = [1, 2, 3]\n    print(xs[2])\n}\n",
    );
    let Some(out) = build_and_run(&ok, "bag_list_ok") else {
        return;
    };
    assert!(out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "3");

    for (name, idx) in [("bag_list_hi", "3"), ("bag_list_neg", "0 - 1")] {
        let bad = compile_verified(
            name,
            &format!(
                "def main() {{\n    let xs = [1, 2, 3]\n    let i = {idx}\n    print(xs[i])\n}}\n"
            ),
        );
        let out = build_and_run(&bad, name).unwrap();
        assert!(!out.status.success(), "{name} must trap");
        assert!(out.stdout.is_empty());
    }

    for (name, idx) in [("bag_list_wr_hi", "3"), ("bag_list_wr_neg", "0 - 1")] {
        let bad = compile_verified(
            name,
            &format!(
                "def main() {{\n    let xs = [1, 2, 3]\n    let i = {idx}\n    xs[i] = 9\n    print(1)\n}}\n"
            ),
        );
        let out = build_and_run(&bad, name).unwrap();
        assert!(!out.status.success(), "{name} must trap");
        assert!(out.stdout.is_empty());
    }
}

#[test]
fn verifies_int_division_and_modulo_guards() {
    let ir = compile_verified(
        "div_guard_e2e",
        "def main(a: int, b: int) {\n    print(a / b)\n    print(a % b)\n    print(a // b)\n}\n",
    );
    assert!(ir.contains("icmp eq i32"));
    assert!(ir.contains("-2147483648"));
    assert!(ir.contains("div.trap."));
    assert!(ir.contains("call void @abort()"));
    assert!(ir.contains("declare void @abort()"));
    assert!(ir.contains("sdiv i32"));
    assert!(ir.contains("srem i32"));
}

#[test]
fn int_division_by_zero_and_overflow_trap_at_runtime() {
    let ok = compile_verified(
        "div_ok",
        "def main() {\n    let a = 0 - 7\n    let b = 2\n    print(a // b)\n    print(a % b)\n}\n",
    );
    let Some(out) = build_and_run(&ok, "bag_div_ok") else {
        return;
    };
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines, ["-4", "-1"]);

    for (name, op) in [
        ("bag_div_zero", "/"),
        ("bag_mod_zero", "%"),
        ("bag_fdiv_zero", "//"),
    ] {
        let bad = compile_verified(
            name,
            &format!("def main() {{\n    let a = 5\n    let z = 0\n    print(a {op} z)\n}}\n"),
        );
        let out = build_and_run(&bad, name).unwrap();
        assert!(!out.status.success(), "{name} must trap");
    }

    for (name, op) in [
        ("bag_min_div", "/"),
        ("bag_min_mod", "%"),
        ("bag_min_fdiv", "//"),
    ] {
        let bad = compile_verified(
            name,
            &format!(
                "def main() {{\n    let a = 0 - 2147483647 - 1\n    let m = 0 - 1\n    print(a {op} m)\n}}\n"
            ),
        );
        let out = build_and_run(&bad, name).unwrap();
        assert!(!out.status.success(), "{name} must trap");
        assert!(out.stdout.is_empty());
    }
}

#[test]
fn verifies_dynamic_snprintf_formatting() {
    let ir = compile_verified(
        "format_e2e",
        "def main() {\n    let name = \"world\"\n    let x = 42\n    let s = f\"hello {name}, answer is {x}\"\n    print(s)\n}\n",
    );
    assert!(ir.contains("@snprintf(ptr null, i64 0, ptr @"));
    assert!(ir.contains("select i1"));
    assert!(ir.contains("call ptr @malloc(i64 %"));
    assert!(!ir.contains("malloc(i64 256)"));
    assert_eq!(
        ir.matches("= call i32 (ptr, i64, ptr, ...) @snprintf(")
            .count(),
        2
    );
    assert!(ir.contains("fmt.oom."));
    assert!(ir.contains("store i8 0, ptr %"));
}

#[test]
fn format_argument_side_effects_evaluated_once() {
    let ir = compile_verified(
        "format_once",
        "def next(n: int) -> int {\n    print(n)\n    return n + 1\n}\n\ndef main() {\n    let s = f\"v={next(1)}\"\n    print(s)\n}\n",
    );
    assert_eq!(ir.matches("call i32 @next(").count(), 1);
    assert_eq!(
        ir.matches("= call i32 (ptr, i64, ptr, ...) @snprintf(")
            .count(),
        2
    );
    if let Some(out) = build_and_run(&ir, "bag_format_once") {
        assert!(out.status.success());
        let stdout = String::from_utf8_lossy(&out.stdout).to_string();
        assert_eq!(stdout.lines().collect::<Vec<_>>(), ["1", "v=2"]);
    }
}

fn int_div_module(ty: BirType) -> String {
    let mut mb = ModuleBuilder::new("div_widths", FileId(0));
    let mut f = mb.start_fn("calc", ty.clone());
    let a = f.add_param("a", ty.clone(), BorrowMode::Owned);
    let b = f.add_param("b", ty.clone(), BorrowMode::Owned);
    let d = expr_binary(
        BirBinOp::Div,
        expr_local(a, ty.clone()),
        expr_local(b, ty.clone()),
        ty.clone(),
    );
    let m = expr_binary(
        BirBinOp::Mod,
        expr_local(a, ty.clone()),
        expr_local(b, ty.clone()),
        ty.clone(),
    );
    f.stmt_expr(d);
    f.stmt_return(Some(m));
    mb.push_fn(f.build());
    let out = emit_llvm_ir(&mb.build(), &LlvmCodegenOptions::default());
    assert!(!out.diagnostics.has_errors());
    verify_llvm_ir(&out.ir).unwrap_or_else(|e| panic!("invalid IR:\n{}\nerrors: {e:?}", out.ir));
    out.ir
}

#[test]
fn int_div_guard_uses_exact_int_min_for_each_width() {
    for (ty, llty, min) in [
        (BirType::I8, "i8", "-128"),
        (BirType::I16, "i16", "-32768"),
        (BirType::I32, "i32", "-2147483648"),
        (BirType::I64, "i64", "-9223372036854775808"),
    ] {
        let ir = int_div_module(ty);
        assert!(
            ir.contains(&format!("icmp eq {llty} %t0, {min}")),
            "{llty}\n{ir}"
        );
        assert!(ir.contains(", -1"), "{llty}");
        assert!(ir.contains(&format!("sdiv {llty}")));
        assert!(ir.contains(&format!("srem {llty}")));
    }
}

#[test]
fn unsigned_div_guard_checks_only_zero() {
    for (ty, llty) in [
        (BirType::U8, "i8"),
        (BirType::U32, "i32"),
        (BirType::U64, "i64"),
    ] {
        let ir = int_div_module(ty);
        assert!(ir.contains(&format!("icmp eq {llty} %t1, 0")));
        assert!(ir.contains(&format!("udiv {llty}")));
        assert!(ir.contains(&format!("urem {llty}")));
        assert!(
            !ir.contains(", -1"),
            "unsigned must not have -1 check\n{ir}"
        );
    }
}

fn raise_expr(ty: BirType) -> BirExpr {
    BirExpr::new(BirExprKind::Raise(Box::new(expr_i32(1))), ty, Span::dummy())
}

/// Inputs whose operands already terminated the block must still produce
/// valid IR (no dangling SSA uses in resurrected `*.ok` blocks).
#[test]
fn terminated_block_inputs_stay_valid_ir() {
    let list_ty = BirType::List(Box::new(BirType::I32));
    let mut mb = ModuleBuilder::new("terminated", FileId(0));

    let new_fn =
        |mb: &ModuleBuilder, name: &str| mb.start_fn(name, BirType::Unit).set_raises(BirType::I32);
    let list_lit = || {
        BirExpr::new(
            BirExprKind::List(vec![expr_i32(1), expr_i32(2)]),
            BirType::List(Box::new(BirType::I32)),
            Span::dummy(),
        )
    };

    // xs[0] = raise
    let mut f = new_fn(&mb, "assign_value_raises");
    let xs = f.add_local("xs", list_ty.clone(), true);
    f.stmt_let(xs, list_lit());
    f.push_stmt(BirStmt::new(
        BirStmtKind::Assign {
            target: BirPlace::Index {
                base: Box::new(BirPlace::Local(xs)),
                index: Box::new(expr_i32(0)),
            },
            value: raise_expr(BirType::I32),
        },
        Span::dummy(),
    ));
    f.stmt_return(None);
    mb.push_fn(f.build());

    // xs[raise] = 1
    let mut f = new_fn(&mb, "assign_index_raises");
    let xs = f.add_local("xs", list_ty.clone(), true);
    f.stmt_let(xs, list_lit());
    f.push_stmt(BirStmt::new(
        BirStmtKind::Assign {
            target: BirPlace::Index {
                base: Box::new(BirPlace::Local(xs)),
                index: Box::new(raise_expr(BirType::I32)),
            },
            value: expr_i32(1),
        },
        Span::dummy(),
    ));
    f.stmt_return(None);
    mb.push_fn(f.build());

    // xs[raise]
    let mut f = new_fn(&mb, "index_raises");
    let xs = f.add_local("xs", list_ty.clone(), true);
    f.stmt_let(xs, list_lit());
    f.stmt_expr(BirExpr::new(
        BirExprKind::Index {
            base: Box::new(expr_local(xs, list_ty.clone())),
            index: Box::new(raise_expr(BirType::I32)),
        },
        BirType::I32,
        Span::dummy(),
    ));
    f.stmt_return(None);
    mb.push_fn(f.build());

    // 1 / raise
    let mut f = new_fn(&mb, "div_raises");
    f.stmt_expr(expr_binary(
        BirBinOp::Div,
        expr_i32(1),
        raise_expr(BirType::I32),
        BirType::I32,
    ));
    f.stmt_return(None);
    mb.push_fn(f.build());

    // f"{raise}"
    let mut f = new_fn(&mb, "format_raises");
    f.stmt_expr(BirExpr::new(
        BirExprKind::Format {
            parts: vec![
                BirFormatPart::Literal("v=".into()),
                BirFormatPart::Expr {
                    expr: raise_expr(BirType::I32),
                    spec: None,
                },
            ],
        },
        BirType::Str,
        Span::dummy(),
    ));
    f.stmt_return(None);
    mb.push_fn(f.build());

    let mut main = mb.start_fn("main", BirType::Unit);
    main.stmt_return(None);
    mb.push_fn(main.build());

    let out = emit_llvm_ir(&mb.build(), &LlvmCodegenOptions::default());
    assert!(!out.diagnostics.has_errors());
    verify_llvm_ir(&out.ir).unwrap_or_else(|e| panic!("invalid IR:\n{}\nerrors: {e:?}", out.ir));
    if let Some(out) = build_and_run(&out.ir, "bag_terminated") {
        assert!(out.status.success());
    }
}

#[test]
fn long_formatted_string_is_not_truncated() {
    let filler = "x".repeat(400);
    let src = format!(
        "def main() {{\n    let n = 7\n    let s = f\"{filler} {{n}}\"\n    print(s)\n}}\n"
    );
    let ir = compile_verified("format_long", &src);
    let Some(out) = build_and_run(&ir, "bag_format_long") else {
        return;
    };
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim_end(),
        format!("{filler} 7")
    );
}
