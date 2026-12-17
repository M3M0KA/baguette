use std::cell::Cell;

use bag_ast::*;
use bag_bir::{BirType, DeriveKind, SmartPtrKind, TraitBound};
use bag_diag::{codes, DiagnosticBag, LintKind};
use bag_resolve::resolve;
use bag_span::{FileId, Span};

use crate::{typecheck, TypedModule};

struct AstBuilder {
    arena: AstArena,
    file: FileId,
    next_off: Cell<u32>,
}

impl AstBuilder {
    fn new() -> Self {
        Self {
            arena: AstArena::new(),
            file: FileId(0),
            next_off: Cell::new(0),
        }
    }

    fn span(&self) -> Span {
        let s = self.next_off.get();
        self.next_off.set(s + 4);
        Span::new(self.file, s, s + 3)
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

    fn ty_opt(&mut self, inner: TypeId) -> TypeId {
        let sp = self.span();
        self.arena.alloc_type(TypeExpr {
            kind: TypeKind::Optional(inner),
            span: sp,
        })
    }

    fn ty_box(&mut self, inner: TypeId) -> TypeId {
        let sp = self.span();
        self.arena.alloc_type(TypeExpr {
            kind: TypeKind::Box(inner),
            span: sp,
        })
    }

    fn ty_shared(&mut self, inner: TypeId) -> TypeId {
        let sp = self.span();
        self.arena.alloc_type(TypeExpr {
            kind: TypeKind::Shared(inner),
            span: sp,
        })
    }

    fn ident(&mut self, name: &str) -> ExprId {
        let s = self.sym(name);
        let sp = self.span();
        self.arena.alloc_expr(Expr {
            kind: ExprKind::Ident(s),
            span: sp,
        })
    }

    fn int(&mut self, raw: &str) -> ExprId {
        let s = self.sym(raw);
        let sp = self.span();
        self.arena.alloc_expr(Expr {
            kind: ExprKind::Literal(Literal::Int(s)),
            span: sp,
        })
    }

    fn float(&mut self, raw: &str) -> ExprId {
        let s = self.sym(raw);
        let sp = self.span();
        self.arena.alloc_expr(Expr {
            kind: ExprKind::Literal(Literal::Float(s)),
            span: sp,
        })
    }

    fn str_lit(&mut self, text: &str) -> ExprId {
        let s = self.sym(text);
        let sp = self.span();
        self.arena.alloc_expr(Expr {
            kind: ExprKind::Literal(Literal::Str(s)),
            span: sp,
        })
    }

    fn bool_lit(&mut self, val: bool) -> ExprId {
        let sp = self.span();
        self.arena.alloc_expr(Expr {
            kind: ExprKind::Literal(Literal::Bool(val)),
            span: sp,
        })
    }

    fn none_lit(&mut self) -> ExprId {
        let sp = self.span();
        self.arena.alloc_expr(Expr {
            kind: ExprKind::Literal(Literal::None),
            span: sp,
        })
    }

    fn unary(&mut self, op: UnaryOp, operand: ExprId) -> ExprId {
        let sp = self.span();
        self.arena.alloc_expr(Expr {
            kind: ExprKind::Unary { op, operand },
            span: sp,
        })
    }

    fn binary(&mut self, op: BinaryOp, lhs: ExprId, rhs: ExprId) -> ExprId {
        let sp = self.span();
        self.arena.alloc_expr(Expr {
            kind: ExprKind::Binary { op, lhs, rhs },
            span: sp,
        })
    }

    fn field(&mut self, object: ExprId, field_name: &str) -> ExprId {
        let f = self.sym(field_name);
        let sp = self.span();
        self.arena.alloc_expr(Expr {
            kind: ExprKind::Field { object, field: f },
            span: sp,
        })
    }

    fn call(&mut self, callee: ExprId, args: Vec<ExprId>) -> ExprId {
        let call_args = args
            .into_iter()
            .map(|value| CallArg {
                name: None,
                value,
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

    fn self_expr(&mut self) -> ExprId {
        let sp = self.span();
        self.arena.alloc_expr(Expr {
            kind: ExprKind::SelfExpr,
            span: sp,
        })
    }

    fn stmt(&mut self, kind: StmtKind) -> StmtId {
        let sp = self.span();
        self.arena.alloc_stmt(Stmt { kind, span: sp })
    }

    fn block(&self, stmts: Vec<StmtId>) -> Block {
        Block {
            stmts,
            tail: None,
            span: self.span(),
        }
    }

    fn param(&mut self, name: &str, ty: Option<TypeId>) -> Param {
        Param {
            name: self.sym(name),
            ty,
            default: None,
            span: self.span(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn fn_item(
        &mut self,
        vis: Visibility,
        name: &str,
        params: Vec<Param>,
        ret_ty: Option<TypeId>,
        raises_ty: Option<TypeId>,
        body: Block,
    ) -> ItemId {
        let n = self.sym(name);
        let sp = self.span();
        self.arena.alloc_item(Item {
            kind: ItemKind::Fn(FnDecl {
                vis,
                is_async: false,
                name: n,
                generics: vec![],
                self_param: None,
                params,
                ret_ty,
                raises_ty,
                body: Some(body),
                span: sp,
            }),
            span: sp,
        })
    }

    fn check(
        &mut self,
        items: Vec<ItemId>,
    ) -> (bag_resolve::ResolvedModule, TypedModule, DiagnosticBag) {
        let module = Module {
            file: self.file,
            items,
            span: self.span(),
        };
        let mut diags = DiagnosticBag::new();
        let resolved = resolve(&self.arena, &module, &mut diags);
        let typed = typecheck(&self.arena, &module, &resolved, &mut diags);
        (resolved, typed, diags)
    }

    fn check_strict(
        &mut self,
        items: Vec<ItemId>,
    ) -> (bag_resolve::ResolvedModule, TypedModule, DiagnosticBag) {
        let module = Module {
            file: self.file,
            items,
            span: self.span(),
        };
        let mut diags = DiagnosticBag::with_strict(true);
        let resolved = resolve(&self.arena, &module, &mut diags);
        let typed = typecheck(&self.arena, &module, &resolved, &mut diags);
        (resolved, typed, diags)
    }
}

#[test]
fn types_hello_world() {
    let mut b = AstBuilder::new();
    let print_e = b.ident("print");
    let msg = b.str_lit("hello, baguette!");
    let call_e = b.call(print_e, vec![msg]);
    let s = b.stmt(StmtKind::Expr(call_e));
    let body = b.block(vec![s]);
    let main_item = b.fn_item(Visibility::Public, "main", vec![], None, None, body);

    let (resolved, typed, diags) = b.check(vec![main_item]);
    assert!(!diags.has_errors(), "errors: {:?}", diags.diagnostics());
    assert_eq!(diags.lint_count(), 0);
    assert_eq!(typed.expr_types[&msg], BirType::Str);
    assert_eq!(typed.expr_types[&call_e], BirType::Unit);

    let main_sig = &typed.fn_sigs[&resolved.item_defs[&main_item]];
    assert_eq!(main_sig.ret_ty, BirType::Unit);
    assert!(main_sig.params.is_empty());

    let bagi = typed.interface.as_ref().unwrap().to_string();
    assert!(bagi.contains("pub def main() -> ()"), "bagi:\n{bagi}");
}

#[test]
fn types_recursive_fib_annotated_and_unannotated() {
    for annotated in [true, false] {
        let mut b = AstBuilder::new();
        let n_param_ty = if annotated {
            Some(b.ty_named("int"))
        } else {
            None
        };
        let ret_ty = if annotated {
            Some(b.ty_named("int"))
        } else {
            None
        };

        // if n <= 1: return n
        let n1 = b.ident("n");
        let one1 = b.int("1");
        let cond = b.binary(BinaryOp::Le, n1, one1);
        let n_ret = b.ident("n");
        let s_ret1 = b.stmt(StmtKind::Return(Some(n_ret)));
        let then_b = b.block(vec![s_ret1]);
        let s_if = b.stmt(StmtKind::If {
            cond,
            then_block: then_b,
            elifs: vec![],
            else_block: None,
        });

        // return fib(n - 1) + fib(n - 2)
        let fib_a = b.ident("fib");
        let n2 = b.ident("n");
        let one2 = b.int("1");
        let sub1 = b.binary(BinaryOp::Sub, n2, one2);
        let call1 = b.call(fib_a, vec![sub1]);

        let fib_b = b.ident("fib");
        let n3 = b.ident("n");
        let two = b.int("2");
        let sub2 = b.binary(BinaryOp::Sub, n3, two);
        let call2 = b.call(fib_b, vec![sub2]);

        let sum = b.binary(BinaryOp::Add, call1, call2);
        let s_ret2 = b.stmt(StmtKind::Return(Some(sum)));
        let fib_body = b.block(vec![s_if, s_ret2]);
        let p_n = b.param("n", n_param_ty);
        let fib_item = b.fn_item(
            Visibility::Private,
            "fib",
            vec![p_n],
            ret_ty,
            None,
            fib_body,
        );

        // def main(): print(fib(10))
        let print_e = b.ident("print");
        let fib_c = b.ident("fib");
        let ten = b.int("10");
        let call_fib = b.call(fib_c, vec![ten]);
        let call_print = b.call(print_e, vec![call_fib]);
        let s_main = b.stmt(StmtKind::Expr(call_print));
        let main_body = b.block(vec![s_main]);
        let main_item = b.fn_item(Visibility::Private, "main", vec![], None, None, main_body);

        let (resolved, typed, diags) = b.check(vec![fib_item, main_item]);
        assert!(
            !diags.has_errors(),
            "annotated={annotated}, errors: {:?}",
            diags.diagnostics()
        );
        let fib_sig = &typed.fn_sigs[&resolved.item_defs[&fib_item]];
        assert_eq!(fib_sig.params[0].2, BirType::int());
        assert_eq!(fib_sig.ret_ty, BirType::int());
        assert!(fib_sig.generics.is_empty());
        assert_eq!(typed.expr_types[&call_fib], BirType::I32);
    }
}

#[test]
fn default_i32_context_sizing_overflow_and_no_implicit_coercion() {
    let mut b = AstBuilder::new();
    // x = 42           -> defaults to i32
    // x_i32: i32 = 42  -> concrete i32
    // y: u8 = 255      -> ok (context-sized u8)
    // z: u8 = 256      -> E0004 overflow
    // neg_ok: i8 = -128  -> ok
    // neg_bad: i8 = -129 -> E0004 overflow
    // big = 3000000000 -> E0004 overflow (default i32)
    // bad_add = x_i32 + y   -> E0300 (i32 vs u8, no implicit coercion)
    // bad_flt = 1 + 2.5     -> E0300 (int vs float, no implicit coercion)
    let x_lhs = b.ident("x");
    let lit42 = b.int("42");
    let s1 = b.stmt(StmtKind::Assign {
        target: x_lhs,
        ty: None,
        value: lit42,
    });

    let xi_lhs = b.ident("x_i32");
    let i32_ty = b.ty_named("i32");
    let lit42b = b.int("42");
    let s1b = b.stmt(StmtKind::Assign {
        target: xi_lhs,
        ty: Some(i32_ty),
        value: lit42b,
    });

    let y_lhs = b.ident("y");
    let u8_ty1 = b.ty_named("u8");
    let lit255 = b.int("255");
    let s2 = b.stmt(StmtKind::Assign {
        target: y_lhs,
        ty: Some(u8_ty1),
        value: lit255,
    });

    let z_lhs = b.ident("z");
    let u8_ty2 = b.ty_named("u8");
    let lit256 = b.int("256");
    let s3 = b.stmt(StmtKind::Assign {
        target: z_lhs,
        ty: Some(u8_ty2),
        value: lit256,
    });

    let neg_ok_lhs = b.ident("neg_ok");
    let i8_ty1 = b.ty_named("i8");
    let lit128 = b.int("128");
    let neg128 = b.unary(UnaryOp::Neg, lit128);
    let s4 = b.stmt(StmtKind::Assign {
        target: neg_ok_lhs,
        ty: Some(i8_ty1),
        value: neg128,
    });

    let neg_bad_lhs = b.ident("neg_bad");
    let i8_ty2 = b.ty_named("i8");
    let lit129 = b.int("129");
    let neg129 = b.unary(UnaryOp::Neg, lit129);
    let s5 = b.stmt(StmtKind::Assign {
        target: neg_bad_lhs,
        ty: Some(i8_ty2),
        value: neg129,
    });

    let big_lhs = b.ident("big");
    let lit_big = b.int("3_000_000_000");
    let s6 = b.stmt(StmtKind::Assign {
        target: big_lhs,
        ty: None,
        value: lit_big,
    });

    let bad_add_lhs = b.ident("bad_add");
    let x_use = b.ident("x_i32");
    let y_use = b.ident("y");
    let add_xy = b.binary(BinaryOp::Add, x_use, y_use);
    let s7 = b.stmt(StmtKind::Assign {
        target: bad_add_lhs,
        ty: None,
        value: add_xy,
    });

    let bad_flt_lhs = b.ident("bad_flt");
    let i1 = b.int("1");
    let f25 = b.float("2.5");
    let add_if = b.binary(BinaryOp::Add, i1, f25);
    let s8 = b.stmt(StmtKind::Assign {
        target: bad_flt_lhs,
        ty: None,
        value: add_if,
    });

    let body = b.block(vec![s1, s1b, s2, s3, s4, s5, s6, s7, s8]);
    let f = b.fn_item(Visibility::Private, "nums", vec![], None, None, body);
    let (_resolved, typed, diags) = b.check(vec![f]);

    assert_eq!(typed.expr_types[&lit42], BirType::I32);
    assert_eq!(typed.expr_types[&lit255], BirType::U8);
    assert_eq!(typed.expr_types[&neg128], BirType::I8);

    let overflow_count = diags
        .diagnostics()
        .iter()
        .filter(|d| d.code == Some(codes::E0004))
        .count();
    let mismatch_count = diags
        .diagnostics()
        .iter()
        .filter(|d| d.code == Some(codes::E0300))
        .count();
    assert_eq!(
        overflow_count,
        3,
        "expected 3 overflows: {:?}",
        diags.diagnostics()
    );
    assert_eq!(
        mismatch_count,
        2,
        "expected 2 mismatches: {:?}",
        diags.diagnostics()
    );
}

#[test]
fn auto_generics_with_inferred_bounds_add_and_cmp() {
    let mut b = AstBuilder::new();

    // pub def add(a, b): return a + b
    let a_e = b.ident("a");
    let b_e = b.ident("b");
    let sum = b.binary(BinaryOp::Add, a_e, b_e);
    let ret = b.stmt(StmtKind::Return(Some(sum)));
    let add_body = b.block(vec![ret]);
    let pa = b.param("a", None);
    let pb = b.param("b", None);
    let add_item = b.fn_item(
        Visibility::Public,
        "add",
        vec![pa, pb],
        None,
        None,
        add_body,
    );

    // pub def cmp(x, y): return x < y  (uncalled -> still generalizes with PartialOrd!)
    let x_e = b.ident("x");
    let y_e = b.ident("y");
    let lt = b.binary(BinaryOp::Lt, x_e, y_e);
    let ret_lt = b.stmt(StmtKind::Return(Some(lt)));
    let cmp_body = b.block(vec![ret_lt]);
    let px = b.param("x", None);
    let py = b.param("y", None);
    let cmp_item = b.fn_item(
        Visibility::Public,
        "cmp",
        vec![px, py],
        None,
        None,
        cmp_body,
    );

    // def main():
    //     print(add(3, 4))
    //     print(add(1.5, 2.0))
    let p1 = b.ident("print");
    let add1 = b.ident("add");
    let i3 = b.int("3");
    let i4 = b.int("4");
    let call_add_int = b.call(add1, vec![i3, i4]);
    let call_p1 = b.call(p1, vec![call_add_int]);
    let s1 = b.stmt(StmtKind::Expr(call_p1));

    let p2 = b.ident("print");
    let add2 = b.ident("add");
    let f1 = b.float("1.5");
    let f2 = b.float("2.0");
    let call_add_flt = b.call(add2, vec![f1, f2]);
    let call_p2 = b.call(p2, vec![call_add_flt]);
    let s2 = b.stmt(StmtKind::Expr(call_p2));

    let main_body = b.block(vec![s1, s2]);
    let main_item = b.fn_item(Visibility::Private, "main", vec![], None, None, main_body);

    let (resolved, typed, diags) = b.check(vec![add_item, cmp_item, main_item]);
    assert!(!diags.has_errors(), "errors: {:?}", diags.diagnostics());

    // `add` generalized to `add[T: Add](a: T, b: T) -> T`
    let add_sig = &typed.fn_sigs[&resolved.item_defs[&add_item]];
    assert_eq!(add_sig.generics.len(), 1);
    assert_eq!(add_sig.generics[0].name, "T");
    assert_eq!(add_sig.generics[0].bounds, vec![TraitBound::simple("Add")]);
    assert_eq!(add_sig.params[0].2, add_sig.ret_ty);
    assert_eq!(add_sig.params[1].2, add_sig.ret_ty);

    // Call sites recorded monomorphized type args `[i32]` and `[f64]`.
    assert_eq!(typed.call_type_args[&call_add_int], vec![BirType::I32]);
    assert_eq!(typed.call_type_args[&call_add_flt], vec![BirType::F64]);
    assert_eq!(typed.expr_types[&call_add_int], BirType::I32);
    assert_eq!(typed.expr_types[&call_add_flt], BirType::F64);

    // `cmp` generalized to `cmp[T: PartialOrd](x: T, y: T) -> bool`
    let cmp_sig = &typed.fn_sigs[&resolved.item_defs[&cmp_item]];
    assert_eq!(cmp_sig.generics.len(), 1);
    assert_eq!(
        cmp_sig.generics[0].bounds,
        vec![TraitBound::simple("PartialOrd")]
    );
    assert_eq!(cmp_sig.ret_ty, BirType::Bool);

    // `.bagi` interface contains generalized signatures!
    let bagi = typed.interface.as_ref().unwrap().to_string();
    assert!(
        bagi.contains("pub def add[T: Add](a: T, b: T) -> T"),
        "bagi:\n{bagi}"
    );
    assert!(
        bagi.contains("pub def cmp[T: PartialOrd](x: T, y: T) -> bool"),
        "bagi:\n{bagi}"
    );

    // `L0003` (`MissingPubTypes`) emitted for unannotated `pub` params and returns!
    assert!(
        diags
            .diagnostics()
            .iter()
            .any(|d| d.lint == Some(LintKind::MissingPubTypes)),
        "expected L0003 lint: {:?}",
        diags.diagnostics()
    );
}

#[test]
fn monomorphic_specialization_when_all_callers_agree() {
    let mut b = AstBuilder::new();
    // def double(x): return x + x
    let x1 = b.ident("x");
    let x2 = b.ident("x");
    let add = b.binary(BinaryOp::Add, x1, x2);
    let ret = b.stmt(StmtKind::Return(Some(add)));
    let body = b.block(vec![ret]);
    let px = b.param("x", None);
    let dbl_item = b.fn_item(Visibility::Private, "double", vec![px], None, None, body);

    // def main(): double(21)
    let dbl = b.ident("double");
    let n21 = b.int("21");
    let call_e = b.call(dbl, vec![n21]);
    let s = b.stmt(StmtKind::Expr(call_e));
    let main_body = b.block(vec![s]);
    let main_item = b.fn_item(Visibility::Private, "main", vec![], None, None, main_body);

    let (resolved, typed, diags) = b.check(vec![dbl_item, main_item]);
    assert!(!diags.has_errors(), "errors: {:?}", diags.diagnostics());

    let sig = &typed.fn_sigs[&resolved.item_defs[&dbl_item]];
    assert!(sig.generics.is_empty(), "should specialize monomorphically");
    assert_eq!(sig.params[0].2, BirType::I32);
    assert_eq!(sig.ret_ty, BirType::I32);
}

#[test]
fn mutually_recursive_scc_infers_both_functions_together() {
    let mut b = AstBuilder::new();

    // def even(n):
    //     if n == 0: return true
    //     return odd(n - 1)
    let en1 = b.ident("n");
    let z1 = b.int("0");
    let eq1 = b.binary(BinaryOp::Eq, en1, z1);
    let t_lit = b.bool_lit(true);
    let ret_t = b.stmt(StmtKind::Return(Some(t_lit)));
    let if1 = b.stmt(StmtKind::If {
        cond: eq1,
        then_block: b.block(vec![ret_t]),
        elifs: vec![],
        else_block: None,
    });
    let odd_c = b.ident("odd");
    let en2 = b.ident("n");
    let one1 = b.int("1");
    let sub1 = b.binary(BinaryOp::Sub, en2, one1);
    let call_odd = b.call(odd_c, vec![sub1]);
    let ret_odd = b.stmt(StmtKind::Return(Some(call_odd)));
    let p_en = b.param("n", None);
    let even_item = b.fn_item(
        Visibility::Private,
        "even",
        vec![p_en],
        None,
        None,
        b.block(vec![if1, ret_odd]),
    );

    // def odd(n):
    //     if n == 0: return false
    //     return even(n - 1)
    let on1 = b.ident("n");
    let z2 = b.int("0");
    let eq2 = b.binary(BinaryOp::Eq, on1, z2);
    let f_lit = b.bool_lit(false);
    let ret_f = b.stmt(StmtKind::Return(Some(f_lit)));
    let if2 = b.stmt(StmtKind::If {
        cond: eq2,
        then_block: b.block(vec![ret_f]),
        elifs: vec![],
        else_block: None,
    });
    let even_c = b.ident("even");
    let on2 = b.ident("n");
    let one2 = b.int("1");
    let sub2 = b.binary(BinaryOp::Sub, on2, one2);
    let call_even = b.call(even_c, vec![sub2]);
    let ret_even = b.stmt(StmtKind::Return(Some(call_even)));
    let p_on = b.param("n", None);
    let odd_item = b.fn_item(
        Visibility::Private,
        "odd",
        vec![p_on],
        None,
        None,
        b.block(vec![if2, ret_even]),
    );

    let (resolved, typed, diags) = b.check(vec![even_item, odd_item]);
    assert!(!diags.has_errors(), "errors: {:?}", diags.diagnostics());

    let even_sig = &typed.fn_sigs[&resolved.item_defs[&even_item]];
    let odd_sig = &typed.fn_sigs[&resolved.item_defs[&odd_item]];
    assert_eq!(even_sig.params[0].2, BirType::I32);
    assert_eq!(even_sig.ret_ty, BirType::Bool);
    assert_eq!(odd_sig.params[0].2, BirType::I32);
    assert_eq!(odd_sig.ret_ty, BirType::Bool);
}

#[test]
fn conflicting_callers_emit_multi_span_e0301() {
    let mut b = AstBuilder::new();

    // def add_one(x): return x + 1
    let x_e = b.ident("x");
    let one = b.int("1");
    let add = b.binary(BinaryOp::Add, x_e, one);
    let ret = b.stmt(StmtKind::Return(Some(add)));
    let px = b.param("x", None);
    let f_item = b.fn_item(
        Visibility::Private,
        "add_one",
        vec![px],
        None,
        None,
        b.block(vec![ret]),
    );

    // def main():
    //     add_one(1i32)
    //     add_one(2i64)
    let f1 = b.ident("add_one");
    let v1 = b.int("1i32");
    let c1 = b.call(f1, vec![v1]);
    let s1 = b.stmt(StmtKind::Expr(c1));

    let f2 = b.ident("add_one");
    let v2 = b.int("2i64");
    let c2 = b.call(f2, vec![v2]);
    let s2 = b.stmt(StmtKind::Expr(c2));

    let main_item = b.fn_item(
        Visibility::Private,
        "main",
        vec![],
        None,
        None,
        b.block(vec![s1, s2]),
    );

    let (_resolved, _typed, diags) = b.check(vec![f_item, main_item]);
    let e0301 = diags
        .diagnostics()
        .iter()
        .find(|d| d.code == Some(codes::E0301))
        .expect("expected E0301 on conflicting i32/i64 callers");
    // Must cite primary param + BOTH conflicting call sites (at least 3 labels total).
    assert!(
        e0301.labels.len() >= 3,
        "expected multi-span labels listing conflicting callers: {:?}",
        e0301.labels
    );
}

#[test]
fn structs_inferred_fields_methods_enums_and_match() {
    let mut b = AstBuilder::new();

    // struct Point:
    //     x = 0.0
    //     y           (inferred from constructor call!)
    //     def sum(self) -> f64: return self.x + self.y
    let x_sym = b.sym("x");
    let y_sym = b.sym("y");
    let def_x = b.float("0.0");
    let f_x_sp = b.span();
    let f_y_sp = b.span();
    let self_sp = b.span();
    let sx_obj = b.self_expr();
    let sx = b.field(sx_obj, "x");
    let sy_obj = b.self_expr();
    let sy = b.field(sy_obj, "y");
    let add_xy = b.binary(BinaryOp::Add, sx, sy);
    let ret_sum = b.stmt(StmtKind::Return(Some(add_xy)));
    let m_ret = b.ty_named("f64");
    let m_sym = b.sym("sum");
    let m_sp = b.span();
    let pt_sym = b.sym("Point");
    let pt_sp = b.span();
    let pt_item = b.arena.alloc_item(Item {
        kind: ItemKind::Struct(StructDecl {
            vis: Visibility::Public,
            name: pt_sym,
            generics: vec![],
            protocols: vec![],
            fields: vec![
                FieldDecl {
                    vis: Visibility::Public,
                    name: x_sym,
                    ty: None,
                    default: Some(def_x),
                    span: f_x_sp,
                },
                FieldDecl {
                    vis: Visibility::Public,
                    name: y_sym,
                    ty: None,
                    default: None,
                    span: f_y_sp,
                },
            ],
            methods: vec![FnDecl {
                vis: Visibility::Public,
                is_async: false,
                name: m_sym,
                generics: vec![],
                self_param: Some(SelfParam { span: self_sp }),
                params: vec![],
                ret_ty: Some(m_ret),
                raises_ty: None,
                body: Some(b.block(vec![ret_sum])),
                span: m_sp,
            }],
            span: pt_sp,
        }),
        span: pt_sp,
    });

    // enum Shape:
    //     Circle(r: f64)
    //     Empty
    let shape_sym = b.sym("Shape");
    let circle_sym = b.sym("Circle");
    let empty_sym = b.sym("Empty");
    let r_sym = b.sym("r");
    let f64_t = b.ty_named("f64");
    let vf_sp = b.span();
    let v1_sp = b.span();
    let v2_sp = b.span();
    let shape_sp = b.span();
    let shape_item = b.arena.alloc_item(Item {
        kind: ItemKind::Enum(EnumDecl {
            vis: Visibility::Public,
            name: shape_sym,
            generics: vec![],
            variants: vec![
                VariantDecl {
                    name: circle_sym,
                    fields: VariantFields::Tuple(vec![VariantField {
                        name: Some(r_sym),
                        ty: f64_t,
                        span: vf_sp,
                    }]),
                    span: v1_sp,
                },
                VariantDecl {
                    name: empty_sym,
                    fields: VariantFields::Unit,
                    span: v2_sp,
                },
            ],
            methods: vec![],
            span: shape_sp,
        }),
        span: shape_sp,
    });

    // def main() -> f64:
    //     p = Point(1.0, 2.0)
    //     s = Shape.Circle(p.sum())
    //     return match s:
    //         Circle(radius): radius
    //         Empty: 0.0
    let p_lhs = b.ident("p");
    let pt_ctor = b.ident("Point");
    let f1 = b.float("1.0");
    let f2 = b.float("2.0");
    let pt_call = b.call(pt_ctor, vec![f1, f2]);
    let s1 = b.stmt(StmtKind::Assign {
        target: p_lhs,
        ty: None,
        value: pt_call,
    });

    let p_use = b.ident("p");
    let p_sum_field = b.field(p_use, "sum");
    let method_call = b.call(p_sum_field, vec![]);

    let s_lhs = b.ident("s");
    let shape_id = b.ident("Shape");
    let shape_circle = b.field(shape_id, "Circle");
    let circle_call = b.call(shape_circle, vec![method_call]);
    let s2 = b.stmt(StmtKind::Assign {
        target: s_lhs,
        ty: None,
        value: circle_call,
    });

    let s_use = b.ident("s");
    let rad_sym = b.sym("radius");
    let rad_pat_sp = b.span();
    let rad_pat = b.arena.alloc_pattern(Pattern {
        kind: PatternKind::Ident(rad_sym),
        span: rad_pat_sp,
    });
    let circle_pat_sp = b.span();
    let circle_pat = b.arena.alloc_pattern(Pattern {
        kind: PatternKind::Variant {
            path: vec![circle_sym],
            fields: vec![FieldPattern {
                name: None,
                pattern: rad_pat,
                span: b.span(),
            }],
            has_rest: false,
        },
        span: circle_pat_sp,
    });
    let rad_expr = b.ident("radius");
    let arm1 = MatchArm {
        pattern: circle_pat,
        guard: None,
        body: Block {
            stmts: vec![],
            tail: Some(rad_expr),
            span: b.span(),
        },
        span: b.span(),
    };

    let empty_pat_sp = b.span();
    let empty_pat = b.arena.alloc_pattern(Pattern {
        kind: PatternKind::Ident(empty_sym),
        span: empty_pat_sp,
    });
    let zero_f = b.float("0.0");
    let arm2 = MatchArm {
        pattern: empty_pat,
        guard: None,
        body: Block {
            stmts: vec![],
            tail: Some(zero_f),
            span: b.span(),
        },
        span: b.span(),
    };

    let match_sp = b.span();
    let match_expr = b.arena.alloc_expr(Expr {
        kind: ExprKind::MatchExpr {
            scrutinee: s_use,
            arms: vec![arm1, arm2],
        },
        span: match_sp,
    });
    let s3 = b.stmt(StmtKind::Return(Some(match_expr)));
    let main_ret = b.ty_named("f64");
    let main_item = b.fn_item(
        Visibility::Private,
        "main",
        vec![],
        Some(main_ret),
        None,
        b.block(vec![s1, s2, s3]),
    );

    let (resolved, typed, diags) = b.check(vec![pt_item, shape_item, main_item]);
    assert!(!diags.has_errors(), "errors: {:?}", diags.diagnostics());

    let pt_def = resolved.item_defs[&pt_item];
    let pt_info = &typed.structs[&pt_def];
    assert_eq!(pt_info.fields[0].ty, BirType::F64);
    assert_eq!(pt_info.fields[1].ty, BirType::F64);
    // Struct with f64 fields derives Debug, Clone, PartialEq, Default — NOT Eq/Hash!
    assert!(pt_info.derives.contains(&DeriveKind::Debug));
    assert!(pt_info.derives.contains(&DeriveKind::PartialEq));
    assert!(!pt_info.derives.contains(&DeriveKind::Eq));
    assert!(!pt_info.derives.contains(&DeriveKind::Hash));

    // Method resolution populated!
    assert_eq!(
        typed.method_resolutions[&method_call],
        resolved.decl_defs[&m_sp]
    );
    assert_eq!(typed.expr_types[&match_expr], BirType::F64);
    assert_eq!(typed.pattern_types[&rad_pat], BirType::F64);
}

#[test]
fn raises_auto_try_try_except_and_unhandled_e0304() {
    let mut b = AstBuilder::new();

    // enum MathError: DivZero
    let err_sym = b.sym("MathError");
    let dz_sym = b.sym("DivZero");
    let var_sp = b.span();
    let enum_sp = b.span();
    let err_item = b.arena.alloc_item(Item {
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

    // pub def div(a: int, b: int) -> int raises MathError:
    //     if b == 0: raise MathError.DivZero
    //     return a / b
    let b_use = b.ident("b");
    let z = b.int("0");
    let cond = b.binary(BinaryOp::Eq, b_use, z);
    let me_id = b.ident("MathError");
    let me_dz = b.field(me_id, "DivZero");
    let s_raise = b.stmt(StmtKind::Raise(me_dz));
    let s_if = b.stmt(StmtKind::If {
        cond,
        then_block: b.block(vec![s_raise]),
        elifs: vec![],
        else_block: None,
    });
    let a_use = b.ident("a");
    let b_use2 = b.ident("b");
    let quot = b.binary(BinaryOp::Div, a_use, b_use2);
    let s_ret = b.stmt(StmtKind::Return(Some(quot)));
    let t_int1 = b.ty_named("int");
    let t_int2 = b.ty_named("int");
    let t_ret = b.ty_named("int");
    let t_err = b.ty_named("MathError");
    let pa = b.param("a", Some(t_int1));
    let pb = b.param("b", Some(t_int2));
    let div_item = b.fn_item(
        Visibility::Public,
        "div",
        vec![pa, pb],
        Some(t_ret),
        Some(t_err),
        b.block(vec![s_if, s_ret]),
    );

    // def propagate(x: int) -> int raises MathError:
    //     return div(x, 2) + 1   <-- auto_try_exprs must include `div(x, 2)`!
    let div_ref1 = b.ident("div");
    let x_use = b.ident("x");
    let two = b.int("2");
    let auto_try_call = b.call(div_ref1, vec![x_use, two]);
    let one = b.int("1");
    let plus1 = b.binary(BinaryOp::Add, auto_try_call, one);
    let s_prop_ret = b.stmt(StmtKind::Return(Some(plus1)));
    let px_t = b.ty_named("int");
    let pr_t = b.ty_named("int");
    let pe_t = b.ty_named("MathError");
    let px = b.param("x", Some(px_t));
    let prop_item = b.fn_item(
        Visibility::Private,
        "propagate",
        vec![px],
        Some(pr_t),
        Some(pe_t),
        b.block(vec![s_prop_ret]),
    );

    // def handled():
    //     try: print(div(10, 0))
    //     except MathError: print("div-zero")
    let pr1 = b.ident("print");
    let div_ref2 = b.ident("div");
    let n10 = b.int("10");
    let n0 = b.int("0");
    let call_in_try = b.call(div_ref2, vec![n10, n0]);
    let call_pr1 = b.call(pr1, vec![call_in_try]);
    let s_try_call = b.stmt(StmtKind::Expr(call_pr1));
    let pr2 = b.ident("print");
    let dz_str = b.str_lit("div-zero");
    let call_pr2 = b.call(pr2, vec![dz_str]);
    let s_exc = b.stmt(StmtKind::Expr(call_pr2));
    let exc_ty = b.ty_named("MathError");
    let s_try = b.stmt(StmtKind::Try {
        body: b.block(vec![s_try_call]),
        excepts: vec![ExceptClause {
            ty: Some(exc_ty),
            binding: None,
            body: b.block(vec![s_exc]),
            span: b.span(),
        }],
        finally: None,
    });
    let handled_item = b.fn_item(
        Visibility::Private,
        "handled",
        vec![],
        None,
        None,
        b.block(vec![s_try]),
    );

    // def unhandled(): div(10, 0)   <-- must emit E0304!
    let div_ref3 = b.ident("div");
    let u10 = b.int("10");
    let u0 = b.int("0");
    let bad_call = b.call(div_ref3, vec![u10, u0]);
    let s_bad = b.stmt(StmtKind::Expr(bad_call));
    let unhandled_item = b.fn_item(
        Visibility::Private,
        "unhandled",
        vec![],
        None,
        None,
        b.block(vec![s_bad]),
    );

    let (resolved, typed, diags) = b.check(vec![
        err_item,
        div_item,
        prop_item,
        handled_item,
        unhandled_item,
    ]);

    // Exactly 1 error: E0304 on `unhandled`!
    assert_eq!(diags.error_count(), 1, "diags: {:?}", diags.diagnostics());
    assert_eq!(diags.diagnostics()[0].code, Some(codes::E0304));

    // `auto_try_exprs` contains BOTH the fallible call in `propagate` AND the fallible call inside
    // `try:` (which `bag-lower` lowers to `?` inside a `Result`-returning block caught by `except`).
    assert!(typed.auto_try_exprs.contains(&auto_try_call));
    assert!(typed.auto_try_exprs.contains(&call_in_try));
    assert_eq!(typed.expr_types[&auto_try_call], BirType::I32);

    // `div` signature records `err_ty: Some(MathError)`.
    let div_sig = &typed.fn_sigs[&resolved.item_defs[&div_item]];
    assert!(div_sig.err_ty.is_some());
    let bagi = typed.interface.as_ref().unwrap().to_string();
    assert!(
        bagi.contains("pub def div(a: i32, b: i32) -> i32 raises MathError"),
        "bagi:\n{bagi}"
    );
}

#[test]
fn optional_lifting_smart_ptrs_collections_and_fstrings() {
    let mut b = AstBuilder::new();

    // struct Node: value: int; next: Node?
    let node_sym = b.sym("Node");
    let val_sym = b.sym("value");
    let next_sym = b.sym("next");
    let int_t = b.ty_named("int");
    let node_t = b.ty_named("Node");
    let opt_node_t = b.ty_opt(node_t);
    let node_sp = b.span();
    let node_item = b.arena.alloc_item(Item {
        kind: ItemKind::Struct(StructDecl {
            vis: Visibility::Private,
            name: node_sym,
            generics: vec![],
            protocols: vec![],
            fields: vec![
                FieldDecl {
                    vis: Visibility::Private,
                    name: val_sym,
                    ty: Some(int_t),
                    default: None,
                    span: b.span(),
                },
                FieldDecl {
                    vis: Visibility::Private,
                    name: next_sym,
                    ty: Some(opt_node_t),
                    default: None,
                    span: b.span(),
                },
            ],
            methods: vec![],
            span: node_sp,
        }),
        span: node_sp,
    });

    // def demo(b_val: box[int], s_val: shared[str]):
    //     leaf = Node(2, None)
    //     head = Node(1, leaf)         <-- implicit Node -> Node? lifting
    //     xs = [1, 2, 3]
    //     m = {"a": 1}
    //     msg = f"val={head.value}"
    let leaf_lhs = b.ident("leaf");
    let n_ctor1 = b.ident("Node");
    let i2 = b.int("2");
    let none1 = b.none_lit();
    let leaf_val = b.call(n_ctor1, vec![i2, none1]);
    let s1 = b.stmt(StmtKind::Assign {
        target: leaf_lhs,
        ty: None,
        value: leaf_val,
    });

    let head_lhs = b.ident("head");
    let n_ctor2 = b.ident("Node");
    let i1 = b.int("1");
    let leaf_ref = b.ident("leaf");
    let head_val = b.call(n_ctor2, vec![i1, leaf_ref]);
    let s2 = b.stmt(StmtKind::Assign {
        target: head_lhs,
        ty: None,
        value: head_val,
    });

    let xs_lhs = b.ident("xs");
    let e1 = b.int("1");
    let e2 = b.int("2");
    let list_sp = b.span();
    let list_e = b.arena.alloc_expr(Expr {
        kind: ExprKind::List(vec![e1, e2]),
        span: list_sp,
    });
    let s3 = b.stmt(StmtKind::Assign {
        target: xs_lhs,
        ty: None,
        value: list_e,
    });

    let m_lhs = b.ident("m");
    let k1 = b.str_lit("a");
    let v1 = b.int("1");
    let dict_sp = b.span();
    let dict_e = b.arena.alloc_expr(Expr {
        kind: ExprKind::Dict(vec![(k1, v1)]),
        span: dict_sp,
    });
    let s4 = b.stmt(StmtKind::Assign {
        target: m_lhs,
        ty: None,
        value: dict_e,
    });

    let msg_lhs = b.ident("msg");
    let head_ref = b.ident("head");
    let head_v = b.field(head_ref, "value");
    let lit_prefix = b.sym("val=");
    let fstr_sp = b.span();
    let fstr_e = b.arena.alloc_expr(Expr {
        kind: ExprKind::FString(vec![
            FStringSegment::Literal(lit_prefix),
            FStringSegment::Expr {
                expr: head_v,
                format_spec: None,
            },
        ]),
        span: fstr_sp,
    });
    let s5 = b.stmt(StmtKind::Assign {
        target: msg_lhs,
        ty: None,
        value: fstr_e,
    });

    let inner_i = b.ty_named("int");
    let box_t = b.ty_box(inner_i);
    let inner_s = b.ty_named("str");
    let shared_t = b.ty_shared(inner_s);
    let p1 = b.param("b_val", Some(box_t));
    let p2 = b.param("s_val", Some(shared_t));
    let demo_item = b.fn_item(
        Visibility::Private,
        "demo",
        vec![p1, p2],
        None,
        None,
        b.block(vec![s1, s2, s3, s4, s5]),
    );

    let (resolved, typed, diags) = b.check(vec![node_item, demo_item]);
    assert!(!diags.has_errors(), "errors: {:?}", diags.diagnostics());

    let demo_sig = &typed.fn_sigs[&resolved.item_defs[&demo_item]];
    assert_eq!(
        demo_sig.params[0].2,
        BirType::smart_ptr(SmartPtrKind::Box, BirType::I32)
    );
    assert_eq!(
        demo_sig.params[1].2,
        BirType::smart_ptr(SmartPtrKind::Rc, BirType::Str)
    );
    assert_eq!(typed.expr_types[&list_e], BirType::list(BirType::I32));
    assert_eq!(
        typed.expr_types[&dict_e],
        BirType::dict(BirType::Str, BirType::I32)
    );
    assert_eq!(typed.expr_types[&fstr_e], BirType::Str);
}

#[test]
fn l0003_promoted_to_error_under_strict_mode() {
    let mut b = AstBuilder::new();
    // pub def identity(x): return x
    let x_e = b.ident("x");
    let s = b.stmt(StmtKind::Return(Some(x_e)));
    let px = b.param("x", None);
    let f = b.fn_item(
        Visibility::Public,
        "identity",
        vec![px],
        None,
        None,
        b.block(vec![s]),
    );

    let (_resolved, _typed, diags) = b.check_strict(vec![f]);
    assert!(
        diags.has_errors(),
        "strict mode must promote L0003 to error"
    );
    assert_eq!(diags.lint_count(), 2); // missing param type + missing return type
    assert!(diags
        .diagnostics()
        .iter()
        .all(|d| d.code == Some(codes::L0003)));
}

#[test]
fn non_exhaustive_match_emits_e0305() {
    let mut b = AstBuilder::new();

    // enum Color: Red; Green; Blue
    let color_sym = b.sym("Color");
    let red_sym = b.sym("Red");
    let green_sym = b.sym("Green");
    let blue_sym = b.sym("Blue");
    let esp = b.span();
    let enum_item = b.arena.alloc_item(Item {
        kind: ItemKind::Enum(EnumDecl {
            vis: Visibility::Private,
            name: color_sym,
            generics: vec![],
            variants: vec![
                VariantDecl {
                    name: red_sym,
                    fields: VariantFields::Unit,
                    span: b.span(),
                },
                VariantDecl {
                    name: green_sym,
                    fields: VariantFields::Unit,
                    span: b.span(),
                },
                VariantDecl {
                    name: blue_sym,
                    fields: VariantFields::Unit,
                    span: b.span(),
                },
            ],
            methods: vec![],
            span: esp,
        }),
        span: esp,
    });

    // def check(c: Color): match c: Red: pass
    let c_ty = b.ty_named("Color");
    let pc = b.param("c", Some(c_ty));
    let c_use = b.ident("c");
    let red_pat_sp = b.span();
    let red_pat = b.arena.alloc_pattern(Pattern {
        kind: PatternKind::Ident(red_sym),
        span: red_pat_sp,
    });
    let pass_s = b.stmt(StmtKind::Pass);
    let match_s = b.stmt(StmtKind::Match {
        scrutinee: c_use,
        arms: vec![MatchArm {
            pattern: red_pat,
            guard: None,
            body: b.block(vec![pass_s]),
            span: b.span(),
        }],
    });
    let fn_item = b.fn_item(
        Visibility::Private,
        "check",
        vec![pc],
        None,
        None,
        b.block(vec![match_s]),
    );

    let (_resolved, _typed, diags) = b.check(vec![enum_item, fn_item]);
    assert!(
        diags
            .diagnostics()
            .iter()
            .any(|d| d.code == Some(codes::E0305)),
        "expected E0305 non-exhaustive match: {:?}",
        diags.diagnostics()
    );
}

#[test]
fn deferred_field_access_specializes_or_reports_conflicting_structs_e0301() {
    // Part A: single struct caller -> specializes `def get_x(p): return p.x` to `(p: Pt) -> f64`.
    {
        let mut b = AstBuilder::new();
        let pt_sym = b.sym("Pt");
        let x_sym = b.sym("x");
        let f64_t = b.ty_named("f64");
        let sp = b.span();
        let pt_item = b.arena.alloc_item(Item {
            kind: ItemKind::Struct(StructDecl {
                vis: Visibility::Private,
                name: pt_sym,
                generics: vec![],
                protocols: vec![],
                fields: vec![FieldDecl {
                    vis: Visibility::Private,
                    name: x_sym,
                    ty: Some(f64_t),
                    default: None,
                    span: b.span(),
                }],
                methods: vec![],
                span: sp,
            }),
            span: sp,
        });

        let p_use = b.ident("p");
        let px_e = b.field(p_use, "x");
        let ret = b.stmt(StmtKind::Return(Some(px_e)));
        let pp = b.param("p", None);
        let get_x = b.fn_item(
            Visibility::Private,
            "get_x",
            vec![pp],
            None,
            None,
            b.block(vec![ret]),
        );

        let gx_id = b.ident("get_x");
        let pt_c = b.ident("Pt");
        let flt = b.float("3.5");
        let pt_v = b.call(pt_c, vec![flt]);
        let call_gx = b.call(gx_id, vec![pt_v]);
        let s = b.stmt(StmtKind::Expr(call_gx));
        let main_item = b.fn_item(
            Visibility::Private,
            "main",
            vec![],
            None,
            None,
            b.block(vec![s]),
        );

        let (resolved, typed, diags) = b.check(vec![pt_item, get_x, main_item]);
        assert!(!diags.has_errors(), "errors: {:?}", diags.diagnostics());
        let gx_sig = &typed.fn_sigs[&resolved.item_defs[&get_x]];
        assert_eq!(gx_sig.ret_ty, BirType::F64);
        assert!(matches!(gx_sig.params[0].2, BirType::Struct { ref name, .. } if name == "Pt"));
        assert_eq!(typed.expr_types[&call_gx], BirType::F64);
    }

    // Part B: two distinct structs called on `get_x` -> E0301 citing both call sites!
    {
        let mut b = AstBuilder::new();
        let a_sym = b.sym("A");
        let b_sym = b.sym("B");
        let x_sym = b.sym("x");
        let t1 = b.ty_named("i32");
        let t2 = b.ty_named("i32");
        let sp_a = b.span();
        let a_item = b.arena.alloc_item(Item {
            kind: ItemKind::Struct(StructDecl {
                vis: Visibility::Private,
                name: a_sym,
                generics: vec![],
                protocols: vec![],
                fields: vec![FieldDecl {
                    vis: Visibility::Private,
                    name: x_sym,
                    ty: Some(t1),
                    default: None,
                    span: b.span(),
                }],
                methods: vec![],
                span: sp_a,
            }),
            span: sp_a,
        });
        let sp_b = b.span();
        let b_item = b.arena.alloc_item(Item {
            kind: ItemKind::Struct(StructDecl {
                vis: Visibility::Private,
                name: b_sym,
                generics: vec![],
                protocols: vec![],
                fields: vec![FieldDecl {
                    vis: Visibility::Private,
                    name: x_sym,
                    ty: Some(t2),
                    default: None,
                    span: b.span(),
                }],
                methods: vec![],
                span: sp_b,
            }),
            span: sp_b,
        });

        let p_use = b.ident("p");
        let px_e = b.field(p_use, "x");
        let ret = b.stmt(StmtKind::Return(Some(px_e)));
        let pp = b.param("p", None);
        let get_x = b.fn_item(
            Visibility::Private,
            "get_x",
            vec![pp],
            None,
            None,
            b.block(vec![ret]),
        );

        let gx1 = b.ident("get_x");
        let a_c = b.ident("A");
        let i1 = b.int("1");
        let a_v = b.call(a_c, vec![i1]);
        let c1 = b.call(gx1, vec![a_v]);
        let s1 = b.stmt(StmtKind::Expr(c1));

        let gx2 = b.ident("get_x");
        let b_c = b.ident("B");
        let i2 = b.int("2");
        let b_v = b.call(b_c, vec![i2]);
        let c2 = b.call(gx2, vec![b_v]);
        let s2 = b.stmt(StmtKind::Expr(c2));

        let main_item = b.fn_item(
            Visibility::Private,
            "main",
            vec![],
            None,
            None,
            b.block(vec![s1, s2]),
        );

        let (_resolved, _typed, diags) = b.check(vec![a_item, b_item, get_x, main_item]);
        let e0301 = diags
            .diagnostics()
            .iter()
            .find(|d| d.code == Some(codes::E0301))
            .expect("expected E0301 on conflicting struct callers");
        assert!(e0301.labels.len() >= 3, "labels: {:?}", e0301.labels);
    }
}

#[test]
fn loops_comprehensions_aliases_consts_protocols_spawn_unsafe_rust() {
    let mut b = AstBuilder::new();

    // type UserId = i64
    let uid_sym = b.sym("UserId");
    let i64_t = b.ty_named("i64");
    let alias_sp = b.span();
    let alias_item = b.arena.alloc_item(Item {
        kind: ItemKind::TypeAlias(TypeAliasDecl {
            vis: Visibility::Public,
            name: uid_sym,
            generics: vec![],
            ty: i64_t,
            span: alias_sp,
        }),
        span: alias_sp,
    });

    // const LIMIT: i64 = 100
    let lim_sym = b.sym("LIMIT");
    let uid_t = b.ty_named("UserId");
    let c_val = b.int("100");
    let const_sp = b.span();
    let const_item = b.arena.alloc_item(Item {
        kind: ItemKind::Const(ConstDecl {
            vis: Visibility::Public,
            name: lim_sym,
            ty: Some(uid_t),
            value: c_val,
            span: const_sp,
        }),
        span: const_sp,
    });

    // def run() -> List[i32]:
    //     total = 0
    //     for i in range(10):
    //         total += i
    //     doubled = [x * 2 for x in range(5) if x > 0]
    //     spawn:
    //         print(total)
    //     unsafe:
    //         rust: "let _ = 1;"
    //     return doubled
    let tot_lhs = b.ident("total");
    let z = b.int("0");
    let s1 = b.stmt(StmtKind::Assign {
        target: tot_lhs,
        ty: None,
        value: z,
    });

    let i_sym = b.sym("i");
    let i_pat = b.arena.alloc_pattern(Pattern {
        kind: PatternKind::Ident(i_sym),
        span: b.span(),
    });
    let rng_id = b.ident("range");
    let ten = b.int("10");
    let rng_call = b.call(rng_id, vec![ten]);
    let tot_t = b.ident("total");
    let i_use = b.ident("i");
    let aug = b.stmt(StmtKind::AugAssign {
        target: tot_t,
        op: AugAssignOp::Add,
        value: i_use,
    });
    let s_for = b.stmt(StmtKind::For {
        pattern: i_pat,
        iter: rng_call,
        body: b.block(vec![aug]),
    });

    let x_sym = b.sym("x");
    let x_pat = b.arena.alloc_pattern(Pattern {
        kind: PatternKind::Ident(x_sym),
        span: b.span(),
    });
    let rng2 = b.ident("range");
    let five = b.int("5");
    let rng2_call = b.call(rng2, vec![five]);
    let x_c = b.ident("x");
    let z2 = b.int("0");
    let cond = b.binary(BinaryOp::Gt, x_c, z2);
    let x_e = b.ident("x");
    let two = b.int("2");
    let mul = b.binary(BinaryOp::Mul, x_e, two);
    let comp_sp = b.span();
    let comp_e = b.arena.alloc_expr(Expr {
        kind: ExprKind::ListComp {
            element: mul,
            clauses: vec![CompClause {
                pattern: x_pat,
                iter: rng2_call,
                cond: Some(cond),
                span: b.span(),
            }],
        },
        span: comp_sp,
    });
    let dbl_lhs = b.ident("doubled");
    let s_comp = b.stmt(StmtKind::Assign {
        target: dbl_lhs,
        ty: None,
        value: comp_e,
    });

    let pr = b.ident("print");
    let tot_u = b.ident("total");
    let pr_call = b.call(pr, vec![tot_u]);
    let s_pr = b.stmt(StmtKind::Expr(pr_call));
    let s_spawn = b.stmt(StmtKind::Spawn {
        body: b.block(vec![s_pr]),
    });

    let rust_code = b.sym("let _ = 1;");
    let s_rust = b.stmt(StmtKind::InlineRust { code: rust_code });
    let s_unsafe = b.stmt(StmtKind::Unsafe {
        body: b.block(vec![s_rust]),
    });

    let dbl_ret = b.ident("doubled");
    let s_ret = b.stmt(StmtKind::Return(Some(dbl_ret)));

    let run_item = b.fn_item(
        Visibility::Private,
        "run",
        vec![],
        None,
        None,
        b.block(vec![s1, s_for, s_comp, s_spawn, s_unsafe, s_ret]),
    );

    let (resolved, typed, diags) = b.check(vec![alias_item, const_item, run_item]);
    assert!(!diags.has_errors(), "errors: {:?}", diags.diagnostics());
    assert_eq!(
        typed.def_types[&resolved.item_defs[&const_item]],
        BirType::I64
    );
    assert_eq!(typed.expr_types[&comp_e], BirType::list(BirType::I32));
    assert_eq!(typed.pattern_types[&i_pat], BirType::I32);
    assert_eq!(
        typed.fn_sigs[&resolved.item_defs[&run_item]].ret_ty,
        BirType::list(BirType::I32)
    );
}

#[test]
fn smart_ptr_implicit_lifting_shared_box_and_optional_box() {
    let mut b = AstBuilder::new();

    // struct Item: v: int
    let item_sym = b.sym("Item");
    let v_sym = b.sym("v");
    let int_t1 = b.ty_named("int");
    let item_sp = b.span();
    let item_decl = b.arena.alloc_item(Item {
        kind: ItemKind::Struct(StructDecl {
            vis: Visibility::Private,
            name: item_sym,
            generics: vec![],
            protocols: vec![],
            fields: vec![FieldDecl {
                vis: Visibility::Private,
                name: v_sym,
                ty: Some(int_t1),
                default: None,
                span: b.span(),
            }],
            methods: vec![],
            span: item_sp,
        }),
        span: item_sp,
    });

    // struct Node: val: int; next: box[Node]?
    let node_sym = b.sym("Node");
    let val_sym = b.sym("val");
    let next_sym = b.sym("next");
    let int_t2 = b.ty_named("int");
    let node_t = b.ty_named("Node");
    let box_node_t = b.ty_box(node_t);
    let opt_box_node_t = b.ty_opt(box_node_t);
    let node_sp = b.span();
    let node_decl = b.arena.alloc_item(Item {
        kind: ItemKind::Struct(StructDecl {
            vis: Visibility::Private,
            name: node_sym,
            generics: vec![],
            protocols: vec![],
            fields: vec![
                FieldDecl {
                    vis: Visibility::Private,
                    name: val_sym,
                    ty: Some(int_t2),
                    default: None,
                    span: b.span(),
                },
                FieldDecl {
                    vis: Visibility::Private,
                    name: next_sym,
                    ty: Some(opt_box_node_t),
                    default: None,
                    span: b.span(),
                },
            ],
            methods: vec![],
            span: node_sp,
        }),
        span: node_sp,
    });

    // def maybe_num(ok: bool) -> int?:
    //     if ok: return 42
    //     return None
    let ok_t = b.ty_named("bool");
    let p_ok = b.param("ok", Some(ok_t));
    let int_t3 = b.ty_named("int");
    let opt_int_t = b.ty_opt(int_t3);
    let ok_use = b.ident("ok");
    let lit42 = b.int("42");
    let ret42 = b.stmt(StmtKind::Return(Some(lit42)));
    let s_if = b.stmt(StmtKind::If {
        cond: ok_use,
        then_block: b.block(vec![ret42]),
        elifs: vec![],
        else_block: None,
    });
    let none_e = b.none_lit();
    let ret_none = b.stmt(StmtKind::Return(Some(none_e)));
    let maybe_fn = b.fn_item(
        Visibility::Private,
        "maybe_num",
        vec![p_ok],
        Some(opt_int_t),
        None,
        b.block(vec![s_if, ret_none]),
    );

    // def main():
    //     let item: shared[Item] = Item(9)
    //     let rc_int: shared[int] = 10
    //     let leaf = Node(2, None)
    //     let head = Node(1, leaf)   <-- lifts `Node -> box[Node]?`
    let item_pat_sym = b.sym("item");
    let item_pat = b.arena.alloc_pattern(Pattern {
        kind: PatternKind::Ident(item_pat_sym),
        span: b.span(),
    });
    let item_ref_t = b.ty_named("Item");
    let shared_item_t = b.ty_shared(item_ref_t);
    let item_ctor = b.ident("Item");
    let n9 = b.int("9");
    let item_call = b.call(item_ctor, vec![n9]);
    let s1 = b.stmt(StmtKind::Let {
        pattern: item_pat,
        ty: Some(shared_item_t),
        value: item_call,
    });

    let rc_pat_sym = b.sym("rc_int");
    let rc_pat = b.arena.alloc_pattern(Pattern {
        kind: PatternKind::Ident(rc_pat_sym),
        span: b.span(),
    });
    let int_t4 = b.ty_named("int");
    let shared_int_t = b.ty_shared(int_t4);
    let n10 = b.int("10");
    let s2 = b.stmt(StmtKind::Let {
        pattern: rc_pat,
        ty: Some(shared_int_t),
        value: n10,
    });

    let leaf_pat_sym = b.sym("leaf");
    let leaf_pat = b.arena.alloc_pattern(Pattern {
        kind: PatternKind::Ident(leaf_pat_sym),
        span: b.span(),
    });
    let node_ctor1 = b.ident("Node");
    let n2 = b.int("2");
    let none2 = b.none_lit();
    let leaf_call = b.call(node_ctor1, vec![n2, none2]);
    let s3 = b.stmt(StmtKind::Let {
        pattern: leaf_pat,
        ty: None,
        value: leaf_call,
    });

    let head_pat_sym = b.sym("head");
    let head_pat = b.arena.alloc_pattern(Pattern {
        kind: PatternKind::Ident(head_pat_sym),
        span: b.span(),
    });
    let node_ctor2 = b.ident("Node");
    let n1 = b.int("1");
    let leaf_use = b.ident("leaf");
    let head_call = b.call(node_ctor2, vec![n1, leaf_use]);
    let s4 = b.stmt(StmtKind::Let {
        pattern: head_pat,
        ty: None,
        value: head_call,
    });

    let main_fn = b.fn_item(
        Visibility::Private,
        "main",
        vec![],
        None,
        None,
        b.block(vec![s1, s2, s3, s4]),
    );

    let (_resolved, typed, diags) = b.check(vec![item_decl, node_decl, maybe_fn, main_fn]);
    assert!(!diags.has_errors(), "errors: {:?}", diags.diagnostics());
    assert_eq!(
        typed.pattern_types[&rc_pat],
        BirType::smart_ptr(SmartPtrKind::Rc, BirType::I32)
    );
    assert_eq!(typed.expr_types[&lit42], BirType::I32);
    assert_eq!(typed.expr_types[&n10], BirType::I32);
}

#[test]
fn raise_only_body_diverges_and_conflicting_int_str_emits_e0301() {
    let mut b = AstBuilder::new();

    // enum Boom: Fail
    let boom_sym = b.sym("Boom");
    let fail_sym = b.sym("Fail");
    let esp = b.span();
    let boom_item = b.arena.alloc_item(Item {
        kind: ItemKind::Enum(EnumDecl {
            vis: Visibility::Private,
            name: boom_sym,
            generics: vec![],
            variants: vec![VariantDecl {
                name: fail_sym,
                fields: VariantFields::Unit,
                span: b.span(),
            }],
            methods: vec![],
            span: esp,
        }),
        span: esp,
    });

    // def fail_now() -> int raises Boom: raise Boom.Fail
    let b_id = b.ident("Boom");
    let b_fail = b.field(b_id, "Fail");
    let s_raise = b.stmt(StmtKind::Raise(b_fail));
    let ret_int = b.ty_named("int");
    let err_boom = b.ty_named("Boom");
    let fail_fn = b.fn_item(
        Visibility::Private,
        "fail_now",
        vec![],
        Some(ret_int),
        Some(err_boom),
        b.block(vec![s_raise]),
    );

    // def takes_same(x): return x + 1
    let x_e = b.ident("x");
    let one = b.int("1");
    let plus = b.binary(BinaryOp::Add, x_e, one);
    let ret = b.stmt(StmtKind::Return(Some(plus)));
    let px = b.param("x", None);
    let takes_fn = b.fn_item(
        Visibility::Private,
        "takes_same",
        vec![px],
        None,
        None,
        b.block(vec![ret]),
    );

    // def main(): takes_same(1); takes_same("not-an-int")
    let f1 = b.ident("takes_same");
    let n1 = b.int("1");
    let c1 = b.call(f1, vec![n1]);
    let s1 = b.stmt(StmtKind::Expr(c1));
    let f2 = b.ident("takes_same");
    let s_lit = b.str_lit("not-an-int");
    let c2 = b.call(f2, vec![s_lit]);
    let s2 = b.stmt(StmtKind::Expr(c2));
    let main_fn = b.fn_item(
        Visibility::Private,
        "main",
        vec![],
        None,
        None,
        b.block(vec![s1, s2]),
    );

    let (_resolved, _typed, diags) = b.check(vec![boom_item, fail_fn, takes_fn, main_fn]);
    // Exactly 1 error: E0301 on conflicting callers (NO spurious E0300 on `fail_now`!).
    assert_eq!(diags.error_count(), 1, "diags: {:?}", diags.diagnostics());
    assert_eq!(diags.diagnostics()[0].code, Some(codes::E0301));
    assert!(diags.diagnostics()[0].labels.len() >= 3);
}
