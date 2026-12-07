//! Hand-built BIR module fixtures (`hello` and `fib`) for standalone backend & ownership testing.

use bag_bir::builder::*;
use bag_bir::{BirBinOp, BirModule, BirStmt, BirStmtKind, BirType, BorrowMode};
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
