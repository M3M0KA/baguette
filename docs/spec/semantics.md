# Baguette v0 Semantics Specification

This document defines the static typing, error handling, ownership inference, and code generation
semantics that correspond directly to `bag-ast` and `bag-bir` (v0.1.0).

---

## 1. Primitives & Numerics

- `int` is an alias for **`i32`** (`BirType::I32`).
- Explicit integer types: `i8`, `i16`, `i32`, `i64`, `isize`, `u8`, `u16`, `u32`, `u64`, `usize`.
- Floating-point types: `f32`, `f64` (unsuffixed float literals default to `f64`).
- Other primitives: `bool`, `char`, `str`, `()` (unit), `!` (never).
- **No implicit numeric coercions** between distinct types. Unsuffixed integer literals adopt the
  expected integer type from context, defaulting to `i32`. Out-of-range literals for the resolved
  type are a compile error (`E0004` / `E0300`).
- **Overflow:** arithmetic overflow panics in debug builds (matching Rust).
- **Indexing:** indexing with `int` (`i32`) performs a checked conversion to `usize` via
  `bag_std::prelude::checked_index`.
- **`str`:** unified string type in user code; lowers to owned `String` when owned and `&str` when
  inferred as `BorrowMode::SharedRef`.

---

## 2. Block Style Rules

- Each `.bag` file uses exactly one block style: `BlockStyle::Indent` or `BlockStyle::Braces`.
- Style is selected by an optional first-line `#! style: indent` / `#! style: braces` pragma, or
  detected from the first block encountered.
- Mixing styles within a file, or mixing tabs and spaces for indentation in `indent` mode, is a
  hard lexer error **`E0001`**.
- If `bag.toml` sets a project default `style`, files using the other style emit the
  `style-mismatch` (`L0004`) lint.

---

## 3. Static Typing & Bidirectional Inference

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
  `BagiInterface::from_module`, recording the inferred signatures of all `pub` items. Opt-in lint
  `missing-pub-types` (`L0003`) flags unannotated `pub` declarations.
- **`bag explain <fn>`:** prints the inferred signature (types, generic bounds, borrow modes, and
  `raises` clause) from BIR.

---

## 4. Optional Values & Error Handling

- **`T?` / `None`:** lowers to `BirType::Option(T)` (`Option<T>` in Rust).
- **`raises E`:** a function `def f(...) -> T raises E` has effective return type
  `BirType::Result { ok: T, err: E }` (`Result<T, E>` in Rust).
  - Calling a fallible function inside another fallible function auto-inserts
    `BirExprKind::TryPropagate` (`?`) when the error type matches or converts.
  - Calling a fallible function inside a non-fallible function without `try`/`except` is error
    **`E0304`**.
  - `raise e` lowers to `BirStmtKind::Raise(e)` (`return Err(e)`).
  - `try: ... except E as err: ...` lowers to a `match` on the `Result`.

---

## 5. Ownership, Borrowing & Mutability Inference

Ownership inference runs as a BIR-to-BIR pass (`bag-ownership`):

1. **No stored references in structs (v1):** struct/enum fields must own their values (or hold a
   smart pointer). Attempting to store a borrowed reference in a struct is rejected (`E0307`).
2. **Local mutability (`BirLocal::is_mut`):** inferred `true` iff the local is reassigned, mutated
   via `AugAssign` or field/index assignment, or passed to a `BorrowMode::MutRef` parameter.
3. **Parameter `BorrowMode`:**
   - Read-only use -> `BorrowMode::SharedRef` (`&T`, or `&str` for `str`).
   - Mutated in body -> `BorrowMode::MutRef` (`&mut T`).
   - Consumed (moved into return value, struct/enum field, collection, or owned callee) ->
     `BorrowMode::Owned` (`T`).
   - Copy primitives (`BirType::is_copy_primitive()`) default to `BorrowMode::Owned` unless mutated
     through a receiver (`&mut self`).
4. **Call sites & last-use analysis:**
   - Uses of copy primitives emit `BirExprKind::Copy`.
   - The final use of a non-Copy owned value emits `BirExprKind::Move`.
   - Calls expecting `SharedRef` / `MutRef` emit `BirExprKind::Borrow` / `BirExprKind::MutBorrow`.
   - `for x in xs:` iterates by `&` (`BorrowMode::SharedRef`) if `xs` is used after the loop, else
     by move (`BorrowMode::Owned`).
5. **Implicit clones:**
   - When a non-Copy value is needed by move and used again later, `bag-ownership` inserts
     `BirExprKind::Clone { expr, implicit: true }` and emits the **`implicit-clone`** (`L0001`)
     lint. Under `--strict`, `L0001` is promoted to a hard error.
6. **Automatic derives:** structs and enums automatically derive the maximal subset of
   `Debug, Clone, PartialEq, Eq, Hash, Default` supported by all of their fields.

---

## 6. Minimal Smart-Pointer Insertion

`bag-ownership` inserts the smallest [`SmartPtrKind`] wrapper only when ownership cannot be
expressed with plain values, moves, and borrows, and emits the **`implicit-pointer`** (`L0002`)
lint for every automatic insertion (hard error under `--strict`):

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

## 7. Escape Hatches & Concurrency

- **`spawn:`** lowers to `BirStmtKind::Spawn` / `BirExprKind::Spawn` with explicit captured locals.
  `rustc` enforces `Send`/`Sync` (`E0403` via `bag-diagmap` if violated).
- **`unsafe:`** lowers verbatim to `BirStmtKind::UnsafeBlock` (`unsafe { ... }`).
- **`rust: """..."""`** lowers verbatim to `BirStmtKind::InlineRust` / `BirModule::inline_rust`.
