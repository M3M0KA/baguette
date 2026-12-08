# BIR Fixtures (`tests/bir-fixtures`)

Hand-constructed Baguette IR (`BirModule`) fixtures built directly through `bag_bir::builder`.

## Purpose

- **`bag-codegen-rust`:** build and test Rust code emission (including compiling emitted Rust with
  `rustc --edition=2021 -D warnings` and asserting exact stdout and exit code 0) independently of
  frontend passes.
- **`bag-ownership`:** construct unannotated BIR modules and snapshot-test ownership and
  smart-pointer annotations deterministically.
- **`bag-codegen-llvm`:** reuse BIR fixtures as backend smoke tests.

## Provided Fixtures (`src/lib.rs`)

All 11 fixture builders exported by `bag-bir-fixtures`:

1. `hello_module()` — `pub fn main() -> ()` calling `@builtin::print("hello, baguette!")`.
2. `fib_module()` — recursive `pub fn fib(n: i32) -> i32` + `pub fn main() -> ()` printing `fib(10)`.
3. `struct_methods_module()` — `Counter` struct with `&mut self` (`inc`) and `&self` (`get`) methods, verifying `impl Counter` method deduplication and span mapping (`// @bag:...`).
4. `enum_match_module()` — algebraic `Shape` enum (`Rect`, `Square`, `Point`) with `match` destructuring.
5. `auto_clone_module()` — exercises `BirExprKind::Clone { implicit: true }` on a non-`Copy` `str` (`String`).
6. `recursive_box_list_module()` — recursive linked list (`Node { val: i32, next: Option<Box<Node>> }`) with `WrapPtr(Box)` and pattern matching.
7. `raises_try_module()` — fallible `safe_div` and `compute` functions using `raises MathErr`, `Raise`, `TryPropagate` (`?`), and `main() -> Result<(), MathErr>`.
8. `arc_mutex_spawn_module()` — concurrency fixture using `Arc<Mutex<i32>>` (`WrapPtr`/`UnwrapPtr`) with `BirStmtKind::Spawn`.
9. `kitchen_sink_module()` — exercises module `const`, generic `TraitBound`s, lists, dicts, `for` loops, `//`, `**`, f-strings (`BirExprKind::Format`), `BirStmtKind::WithScope`, and `len()`.
10. `method_len_i32_module()` — exercises `.len()` method calls on `&str` and `Vec<String>` returning `i32` via `bag_len`.
11. `try_except_block_module()` — exercises `try`/`except` lowered as a `Result`-typed `BirExprKind::Block` IIFE closure with outer-local mutation and `enum Err` shadowing.

## Tests

### Unit Tests (`src/lib.rs`)
- `hello_bir_pretty_print_is_deterministic` — verifies `pretty_print` and `BagiInterface::from_module` output for `hello_module()`.
- `fib_bir_pretty_print_is_deterministic` — verifies `pretty_print` and `BagiInterface::from_module` output for `fib_module()`.

### End-to-End `rustc -D warnings` Tests (`tests/codegen_e2e.rs`)
All 11 integration tests emit Rust via `bag_codegen_rust::emit_rust`, compile with `rustc --edition=2021 -D warnings`, run the resulting binary, and assert exact stdout & exit code 0:

- `e2e_hello`
- `e2e_fib_10_equals_55`
- `e2e_struct_methods_and_deduplication`
- `e2e_enum_match`
- `e2e_auto_clone`
- `e2e_recursive_box_linked_list`
- `e2e_raises_and_try_propagate`
- `e2e_arc_mutex_spawn`
- `e2e_kitchen_sink`
- `e2e_method_len_returns_i32`
- `e2e_try_except_result_block_iife`

Run fixture verification with:

```powershell
cargo test -p bag-bir-fixtures
```
