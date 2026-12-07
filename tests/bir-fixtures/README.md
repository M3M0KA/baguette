# BIR Fixtures (`tests/bir-fixtures`)

Hand-constructed Baguette IR (`BirModule`) fixtures built directly through `bag_bir::builder`.

## Purpose

- **Lane E (`bag-codegen-rust`)** can build and test Rust code emission (including compiling the
  emitted Rust with `rustc` and asserting stdout) immediately, without waiting for the lexer,
  parser, typechecker, or lowering passes.
- **Lane D (`bag-ownership`)** can construct unannotated BIR modules and snapshot-test ownership
  and smart-pointer annotations deterministically.
- **Future backends (`bag-codegen-llvm`)** reuse these exact fixtures as smoke tests.

## Provided Fixtures

- `hello_module()`: `pub fn main() -> ()` calling `@builtin::print("hello, baguette!")`.
- `fib_module()`: recursive `pub fn fib(n: i32) -> i32` + `pub fn main() -> ()` printing `fib(10)`.

Run fixture verification with:

```powershell
cargo test -p bag-bir-fixtures
```
