# Baguette Language Semantics Specification (M0–M7)

This document defines the static typing, error handling, ownership inference, closure,
`async`/`await`, standard library registry, module/interop, tooling, and code generation semantics
implemented across the Baguette compiler (`bag-token` v0.3.0, `bag-ast` v0.3.0, `bag-bir` v0.3.0,
`bag-diag` v0.3.0, `bag-std-registry` v0.2.0, `bag-types`, `bag-lower`, `bag-ownership`,
`bag-codegen-rust`, `bag-codegen-llvm`, `bag-driver`).

---

## 1. Primitives & Numerics

- `int` is an alias for **`i32`** (`BirType::I32`).
- Explicit signed integer types: `i8`, `i16`, `i32`, `i64`, `isize`.
- Explicit unsigned integer types: `u8`, `u16`, `u32`, `u64`, `usize`.
- Floating-point types: `f32`, `f64` (unsuffixed float literals default to `f64`).
- Other primitives: `bool`, `char`, `str`, `()` (unit), `!` (never).
- **No implicit numeric coercions** between distinct types. Unsuffixed integer literals adopt the
  expected integer type from context, defaulting to `i32`. Out-of-range or malformed literals for
  the resolved type are a compile error (`E0004` / `E0300`).
- **Overflow:** arithmetic overflow panics in debug builds (matching Rust).
- **Indexing:** indexing lists/strings with `int` (`i32`) performs a checked conversion to `usize`
  via `bag_std::prelude::checked_index`.
- **`str`:** unified string type in user code; lowers to owned `String` when owned and `&str` when
  inferred as `BorrowMode::SharedRef`.

---

## 2. Block Style Rules

- Each `.bag` file uses exactly one block style: `BlockStyle::Indent` or `BlockStyle::Braces`.
- Style is selected by an optional first-line `#! style: indent` / `#! style: braces` pragma
  (invalid or duplicate pragmas emit **`E0006`**), or detected from the first block encountered.
- Mixing styles within a file, or mixing tabs and spaces for indentation in `indent` mode, is a
  hard lexer error **`E0001`**. Bad indentation or mismatched dedents emit **`E0002`**.
- If `bag.toml` sets `[package] style` (or `--style` is passed on the CLI), files using the other
  style emit the `style-mismatch` (`L0004`) lint.

---

## 3. Static Typing, Bidirectional Inference & Closures

- Baguette is **statically and strongly typed**. Every expression and binding resolves to a
  concrete or bounded-generic `BirType` at compile time.
- Type annotations are optional on locals, parameters, return types, and struct fields.
- **Inference order:** functions are partitioned into strongly connected components (SCCs) of the
  module call graph and solved bottom-up with Hindley-Milner unification.
  - If all call sites agree on one concrete type, the parameter takes that concrete type.
  - If a parameter is only used through operations/protocols and called with multiple types (or
    exported generically), the function is generalized with inferred `TraitBound`s (e.g.,
    `def add(a, b)` -> `def add[T: Add](a: T, b: T) -> T`) and monomorphized at zero runtime cost.
  - If call sites conflict and no valid generalization exists, emit **`E0301`** citing the
    conflicting call sites and suggesting an explicit annotation.
- **Public API stability (`.bagi`):** every compiled module emits `<module>.bagi` via
  `BagiInterface::from_module`, recording the inferred signatures of all `pub` items (including
  `pub async def`). Opt-in lint `missing-pub-types` (`L0003`) flags unannotated `pub` declarations.
- **`bag explain <file> <fn>`:** prints the inferred signature (types, generic bounds, borrow modes,
  and `raises` clause) from BIR.
- **Closures & `'static` `move` capture hoisting:**
  - Baguette supports pipe lambdas (`|x| expr`, `|a: int, b: int| -> int: ...`, `|req| { ... }`)
    and `fn`-syntax lambdas (`fn(x) => expr`, `fn(x: int) -> int { ... }`), lowering to
    `BirExprKind::Closure { params, ret_ty, body, is_move }`.
  - Parameter and return types are inferred bidirectionally from expected function types (`(A) -> R`).
  - Closures default to borrowing outer locals so non-escaping closures remain `Fn`. When a
    closure is returned from a function (or matches a `BirType::FnPtr` return type) or passed to a
    stdlib `'static` callback parameter (`StdParamSpec::is_static_closure = true`), `bag-lower`
    sets `is_move = true`.
  - In `bag-ownership`, `is_move` closures inspect captured outer locals: for each captured
    non-`Copy` local that remains live after the closure, `bag-ownership` hoists
    `let __cap_k = implicit_clone(x);` before the closure, remaps the capture inside the closure
    body to `__cap_k`, and emits the **`implicit-clone`** (`L0001`) lint (error under `--strict`).

---

## 4. Optional Values, Error Handling & Auto-Derived JSON Codecs

- **`T?` / `None`:** lowers to `BirType::Option(T)` (`Option<T>` in Rust).
- **`raises E`:** a function `def f(...) -> T raises E` has effective return type
  `BirType::Result { ok: T, err: E }` (`Result<T, E>` in Rust).
  - Calling a fallible function inside another fallible function auto-inserts
    `BirExprKind::TryPropagate` (`?`) when the error type matches or converts.
  - Calling a fallible function inside a non-fallible function without `try`/`except` is error
    **`E0304`** (also emitted for `raise` outside a fallible function).
  - `raise e` lowers to `BirStmtKind::Raise(e)` (`return Err(e)`).
  - `try: ... except E as err: ... finally: ...` lowers to a `Result`-typed block IIFE + `match`
    (with optional `finally` execution).
- **Auto-derived JSON codecs (`to_json` / `from_json`):**
  - Any user-defined `struct` or `enum` whose fields are recursively JSON-compatible (primitives
    `bool`, integers, floats, `char`, `str`, `Option[T]`, `List[T]`, `Dict[str, V]`, smart
    pointers over JSON-compatible types, and other JSON-compatible structs/enums) automatically
    gains:
    - Instance method `.to_json() -> str` (using `BorrowMode::SharedRef`)
    - Static constructor `Type.from_json(s: str) -> Type raises JsonError`
  - Calling `to_json()` or `from_json()` on a type with non-JSON-compatible fields emits **`E0306`**.
  - Codegen emits `bag_std::json_traits::BagToJson` / `BagFromJson` implementations on the Rust
    struct/enum without external proc-macro dependencies.

---

## 5. Ownership, Borrowing & Mutability Inference

Ownership inference runs as a BIR-to-BIR pass (`bag-ownership`):

1. **No stored references in structs/enums (v1):** struct and enum fields must own their values (or
   hold a smart pointer). Attempting to store a borrowed reference in a struct/enum field is
   rejected (`E0307`).
2. **Local mutability (`BirLocal::is_mut`):** inferred `true` iff the local is reassigned, mutated
   via `AugAssign` or field/index assignment, or passed to a `BorrowMode::MutRef` parameter.
3. **Parameter `BorrowMode`:**
   - Read-only use -> `BorrowMode::SharedRef` (`&T`, or `&str` for `str`).
   - Mutated in body -> `BorrowMode::MutRef` (`&mut T`).
   - Consumed (moved into return value, struct/enum field, collection, or owned callee) ->
     `BorrowMode::Owned` (`T`).
   - Copy primitives (`BirType::is_copy_primitive()`), `Copy` types, and non-`self` parameters of
     `async def` functions are forced to `BorrowMode::Owned` (unless `self` is mutated via `&mut self`
     or borrowed via `&self`).
4. **Call sites & last-use analysis:**
   - Uses of `Copy` types emit `BirExprKind::Copy`.
   - The final use of a non-`Copy` owned value emits `BirExprKind::Move`.
   - Calls expecting `SharedRef` / `MutRef` emit `BirExprKind::Borrow` / `BirExprKind::MutBorrow`.
   - `for x in xs:` iterates by `&` (`BorrowMode::SharedRef`) if `xs` is used after the loop, else
     by move (`BorrowMode::Owned`).
5. **Implicit clones:**
   - When a non-`Copy` value is needed by move and used again later (or captured into an escaping
     `move` closure while still live), `bag-ownership` inserts
     `BirExprKind::Clone { expr, implicit: true }` and emits the **`implicit-clone`** (`L0001`)
     lint. Under `--strict`, `L0001` is promoted to a hard error.
   - Cloning a shared smart-pointer handle (`Rc`/`RcRefCell`/`Arc`/`ArcMutex`/`ArcRwLock`) is a
     cheap reference-count bump and does **not** emit `L0001`.
6. **Automatic derives:** structs and enums automatically derive the maximal subset of
   `Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default` supported by all of their
   fields; `revalidate_derives` prunes traits invalidated by inserted interior-mutability smart
   pointers (e.g., `RcRefCell` drops `Hash`, `ArcMutex`/`ArcRwLock` drop `PartialEq`/`Eq`/`Hash`).

---

## 6. Minimal Smart-Pointer Insertion

`bag-ownership` inserts the smallest `SmartPtrKind` wrapper only when ownership cannot be expressed
with plain values, moves, and borrows, and emits the **`implicit-pointer`** (`L0002`) lint for
every automatic insertion (hard error under `--strict`):

| Detected Pattern | `SmartPtrKind` | Rust Lowering |
|---|---|---|
| Recursive type cycle (`struct Node: next: Node?`) | `Box` | `Box<T>` |
| Single-thread multi-owner, read-only | `Rc` | `Rc<T>` |
| Single-thread multi-owner, mutated | `RcRefCell` | `Rc<RefCell<T>>` |
| Shared across `spawn` (read-only) | `Arc` | `Arc<T>` |
| Shared across `spawn` (mutated) | `ArcMutex` / `ArcRwLock` | `Arc<Mutex<T>>` / `Arc<RwLock<T>>` |

Explicit user annotations `box[T]` (`SmartPtrKind::Box`) and `shared[T]` (`SmartPtrKind::Rc` or
`Arc` if sent across `spawn`) do **not** trigger `implicit-pointer`.

---

## 7. Async/Await, Concurrency & Escape Hatches

- **`async def` & `Future[T]`:**
  - Declaring `async def f(...) -> T [raises E]` sets `FnDecl::is_async = true` / `BirFn::is_async = true`
    and emits `pub async def` in `.bagi` interfaces.
  - Calling an `async def` returns `Future[T]` (`BirType::Future(T)`), or `Future[Result[T, E]]`
    if fallible; error propagation (`raises E`) is checked at the `await` expression rather than at
    the call site.
  - Non-`self` parameters on `async def` functions are forced to `BorrowMode::Owned` in
    `bag-ownership` so generated `async fn` state machines own their inputs across `.await` points.
- **`await <expr>`:**
  - Only valid inside an `async def` function; using `await` in a synchronous function or closure
    emits **`E0308`**.
  - Accepts `Future[U]` or any stdlib type registering `StdTypeSpec::future_output: Some(U)` (such as
    `Task[T]`); awaiting any non-future type emits **`E0300`**.
  - Unwraps `U` (and if `U` is `Result[T, E]`, auto-propagates `E` inside a fallible `async def` or
    requires `try`/`except`, else emitting **`E0304`**).
- **`async def main()` & Runtime Selection (`[async] runtime`):**
  - `bag.toml` supports `[async] runtime = "builtin"` (default) or `runtime = "tokio"`, mapped to
    `CodegenConfig::async_runtime: AsyncRuntime::{Builtin, Tokio}`.
  - Under `Builtin`, `async def main()` lowers to a synchronous `fn main()` driving the async body
    with `bag_std::async_rt::block_on(async move { ... })`.
  - Under `Tokio`, `async def main()` emits `#[tokio::main] async fn main()` and `bag-driver`
    automatically routes the build through `cargo_bridge`, injecting
    `tokio = { version = "1", features = ["full"] }` into the synthesized `Cargo.toml`.
- **`spawn:`** lowers to `BirStmtKind::Spawn` / `BirExprKind::Spawn` with explicit captured locals.
  `rustc` enforces `Send`/`Sync`, mapped to **`E0403`** via `bag-diagmap` if violated.
- **`unsafe:`** lowers verbatim to `BirStmtKind::UnsafeBlock` (`unsafe { ... }`).
- **`rust: """..."""`** lowers verbatim to `BirStmtKind::InlineRust` / `BirModule::inline_rust`.

---

## 8. Standard Library Registry, Operator Overloading & `libbag_std.rlib`

- **Declarative `StdRegistry` (`bag-std-registry`):**
  - All compiler passes (`bag-resolve`, `bag-types`, `bag-lower`, `bag-ownership`,
    `bag-codegen-rust`) consult `StdRegistry::global()` as the single source of truth for `std.*`
    modules, types, methods, static constructors (including generic static calls like
    `Type[T].method(...)`), fields, constants, `'static` closure flags (`is_static_closure`),
    iteration/membership types (`iter_elem`, `contains_elem`), and `future_output`.
- **Declarative Operator Overloading (`StdOpSpec`):**
  - Types in `StdRegistry` can declare `ops: Vec<StdOpSpec>` over `StdOpKind::{Add, Sub, Mul, Div, Neg, Index}`:
    - **Forward binary (`reverse: false`):** `Self op rhs_ty` -> `rust_fn(lhs, rhs)` with
      `(lhs_mode, rhs_mode)`.
    - **Reverse binary (`reverse: true`):** `rhs_ty op Self` -> `rust_fn(lhs, rhs)` in source
      order with `(lhs_mode, rhs_mode)` (for example, `i32 * Duration` and `Duration * i32`, or
      `f64 * NdArray` and `NdArray * f64`).
    - **Unary (`StdOpKind::Neg`, `rhs_ty: None`):** `-Self` -> `rust_fn(operand)` with `lhs_mode`.
    - **Index (`StdOpKind::Index`):** `Self[idx_ty]` -> `rust_fn(base, index)` with
      `(lhs_mode, rhs_mode)`.
  - `bag-types` resolves operators via `StdRegistry::{find_binary_op, find_unary_op, find_index_op}`,
    `bag-lower` lowers them to `BirCallee::External(canonical_op_rust_path(spec.rust_fn))`, and
    `bag-ownership` reads `(lhs_mode, rhs_mode)` directly via `find_op_by_rust_path`.
- **`libbag_std.rlib` Precompiled Runtime Linking:**
  - When `runtime/bag-std/src/lib.rs` is available, `bag-driver::std_rlib::ensure_bag_std_rlib`
    hashes all `.rs` sources in `runtime/bag-std/src`, the `rustc -V` fingerprint, and debug/release
    mode via FNV-1a, builds `libbag_std-<hash>.rlib` once into the cache directory, and links with
    `CodegenConfig::link_extern_bag_std = true` (`--extern bag_std=...`).
  - Standalone `bag-codegen-rust` invocations with `link_extern_bag_std = false` preserve the
    self-contained `bag_std::EMBEDDED_PRELUDE` fallback.

---

## 9. Multi-File `.bag` Modules & `crates.io` Interop

- **Multi-file `.bag` modules (`bag-resolve::modules`, `bag-types::modules`, `bag-driver::project`):**
  - Local imports (`import utils`, `import models.user as u`, `from utils import add, *`) are
    discovered by DFS from the entry file, searching the importer's directory, entry directory,
    `src/`, and project root for `<seg>.bag` or `<seg>/mod.bag`. Missing modules or missing items
    emit **`E0202`**.
  - **Visibility:** top-level functions, structs, enums, constants, type aliases, and protocols are
    module-private by default; importing or accessing a non-`pub` item from another module emits
    **`E0203`**.
  - **Cycle detection:** circular import chains (`a -> b -> a`) are rejected during module
    discovery with **`E0203`**.
  - **Topological compilation & `.bagi`:** dependency modules are compiled leaves-first, generating
    `<module>.bagi` interfaces (`BagiInterface`) and adapting cross-module struct/enum IDs and
    inferred parameter `BorrowMode`s before multi-module Rust codegen.
- **`crates.io` Interop (`bag.toml` + `import rust.<crate>` + `cargo_bridge`):**
  - `bag.toml` accepts `[dependencies]` and `[dev-dependencies]` (version strings, `path`, `git`
    with `branch`/`tag`/`rev`, `package`, `features`, `default-features`, `optional`, and
    `shim` / `bagi-shim`). Malformed manifests or missing configured shims emit **`E0502`**.
  - `import rust.<crate> [as alias]` and `from rust.<crate>[.subpath] import ...` resolve external
    Rust crates via `ImportTarget::{RustRoot, RustCrate, RustItem}`.
  - Optional `.bagi` type shims (`shims/<crate>.bagi` or explicit `shim = "..."`) supply typed
    `struct`, `enum`, `def`, and `async def` signatures to the typechecker and LSP.
  - When `[dependencies]` is non-empty (or `[async] runtime = "tokio"`), `bag-driver::cargo_bridge`
    synthesizes a cached Cargo project under the build cache, invokes `cargo build --message-format=json`,
    and maps `rustc` JSON diagnostics back to `.bag` source spans via `bag-diagmap`.

---

## 10. Tooling, Codegen Backends & Optimization

- **Formatter (`bag fmt` / `bag-fmt`):**
  - Parses `.bag` source into the AST, preserves comments/trivia, and formats in either `indent` or
    `braces` style (`--style indent|braces`, `--tabs`, `--indent-width N`, `--pragma`, `--check`).
- **Language Server (`bag lsp` / `bag-lsp`):**
  - Zero-dependency JSON-RPC 2.0 LSP 3.17 server over stdio backed by the full compiler frontend,
    supporting `textDocument/publishDiagnostics`, `hover`, `inlayHint`, `definition`,
    `documentSymbol`, and `formatting`.
- **Rust Backend (`--backend rust`, default):**
  - Emits Rust source (`--emit-rust`), BIR (`--emit-bir`), `.bagi` (`--emit-bagi`), and line
    directives mapped by `bag-diagmap`.
  - **Cranelift (`--cranelift`):** on debug builds (and when `[profile.dev] codegen-backend = "cranelift"`
    is set in `bag.toml`), passes `-Z codegen-backend=cranelift` when supported by the active
    nightly `rustc` + `rustc-codegen-cranelift-preview` component (ignored in `--release`, PGO, or
    `--backend llvm`).
- **Direct LLVM IR Backend (`--backend llvm` / `bag-codegen-llvm`):**
  - Lowers BIR directly to textual SSA LLVM 18+ IR with a built-in structural IR verifier
    (`verify_llvm_ir`), emitting `.ll` (`--emit-llvm-ir` or `-o out.ll`) or compiling natively via
    discovered `opt` + `clang`. Also configurable in `bag.toml` via `[profile.release] backend = "llvm"`.
- **Profile-Guided Optimization (PGO):**
  - Supports `--pgo-generate[=<dir>]`, `--pgo-use=<profdata>`, `[profile.release] pgo = true`, and
    the turnkey 3-stage `bag pgo <file|dir>` command (instrumented build -> workload run ->
    `llvm-profdata` merge -> optimized `--release` rebuild).

---

## 11. Diagnostic & Lint Code Catalog

All stable diagnostic codes defined in `bag-diag::codes`:

### Errors (`E0001`–`E0502`)

| Code | Phase | Meaning |
|---|---|---|
| `E0001` | Lexer | Mixed block styles (`indent` vs `braces`) in one file, or mixed tabs/spaces in indent mode |
| `E0002` | Lexer | Invalid indentation or dedent does not match any outer indentation level |
| `E0003` | Lexer | Unterminated string, raw string, char, or f-string literal |
| `E0004` | Lexer / Types | Invalid numeric literal or integer literal overflow |
| `E0005` | Lexer | Unexpected character or invalid token |
| `E0006` | Lexer | Invalid or duplicate `#! style:` pragma |
| `E0100` | Parser | Unexpected token / syntax error |
| `E0101` | Parser | Expected indented or braced block |
| `E0102` | Parser | Expected expression |
| `E0103` | Parser | Expected type annotation (including disallowed `&T` reference syntax) |
| `E0104` | Parser | Expected pattern |
| `E0105` | Parser | Expected identifier |
| `E0200` | Resolver | Unresolved name, symbol, or invalid `break`/`continue` outside loop |
| `E0201` | Resolver | Duplicate definition in the same scope |
| `E0202` | Resolver / Driver | Unresolved module or import path |
| `E0203` | Resolver / Driver | Access to a private item from another module, or circular module import |
| `E0204` | Resolver | Invalid use of `self` outside of a method |
| `E0300` | Types | Type mismatch (including awaiting a non-future type) |
| `E0301` | Types | Cannot infer type or conflicting call sites require an explicit annotation |
| `E0302` | Types | Missing protocol / trait bound |
| `E0303` | Types | Wrong number of arguments in call |
| `E0304` | Types | Unhandled `raises` error or invalid `raise` outside a fallible function |
| `E0305` | Types | Non-exhaustive `match` expression/statement |
| `E0306` | Types | Unknown field/method on type, or non-JSON-compatible `to_json`/`from_json` type |
| `E0307` | Parser / Ownership | Stored borrowed reference inside a struct or enum field (unsupported in v1) |
| `E0308` | Types | `await` used outside of an `async def` function |
| `E0400` | Ownership / Lowering | General ownership or borrow inference error |
| `E0401` | Ownership | Cannot move out of a borrowed value |
| `E0402` | Ownership | Cannot mutate an immutable or shared value |
| `E0403` | Diagmap (`rustc`) | Value captured by `spawn` is not thread-safe (`Send`/`Sync`) |
| `E0500` | Driver / Codegen | Backend codegen, LLVM verification, or toolchain failure |
| `E0501` | Diagmap / Driver | Underlying `rustc` compilation error mapped to Baguette source |
| `E0502` | Driver | Project configuration (`bag.toml`) or `.bagi` shim error |

### Lints (`L0001`–`L0004`)

All lints emit at `Severity::Lint` by default and are promoted to `Severity::Error` under `--strict`:

| Code | Name (`LintKind`) | Meaning |
|---|---|---|
| `L0001` | `implicit-clone` | Automatic `.clone()` inserted to satisfy ownership after a move or escaping `move` closure capture |
| `L0002` | `implicit-pointer` | Automatic smart pointer (`Box`/`Rc`/`Rc<RefCell>`/`Arc`/`Arc<Mutex>`/`Arc<RwLock>`) inserted |
| `L0003` | `missing-pub-types` | Opt-in lint flagging `pub` declarations missing explicit type annotations |
| `L0004` | `style-mismatch` | File block style differs from `bag.toml` `[package] style` or `--style` |
