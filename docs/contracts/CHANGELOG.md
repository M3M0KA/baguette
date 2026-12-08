# Frozen Contract Crates — CHANGELOG & RFC Process

This file tracks all API versions of Baguette's six **contract crates**:

- `bag-span`
- `bag-diag`
- `bag-token`
- `bag-ast`
- `bag-bir`
- `bag-std-registry` (added in v0.2.0)

## RFC Rules (Post-Phase-0 Contract Changes)

Once Phase 0 lands on `main`, lanes A–G work in isolated git workspaces against these frozen
contracts. **Do not directly edit contract crates inside a lane branch.**

If a lane discovers a missing token, AST node, BIR variant, or diagnostic code:

1. Post a short RFC message on the swarm board (or open a contract RFC PR) stating:
   - Target crate and exact proposed additive type/variant/method.
   - Which lane(s) are affected and whether the change is backwards-compatible.
2. Add a dated entry under `## Unreleased / RFCs` below once approved by the Integrator /
   Coordinator.
3. Prefer **strictly additive** changes (new enum variants only when downstream match arms can be
   updated in the same integration commit, or new helper methods/fields with defaults).
4. Bump the contract minor/patch version when breaking changes occur.

---

## v0.1.0 — Phase 0 Initial Freeze

### `bag-span` v0.1.0
- `FileId(u32)` with `FileId::DUMMY`, `index()`, `is_dummy()`.
- `Span { file, start, end }` with `new`, `point`, `dummy`, `len`, `is_empty`, `range`, `merge`.
- `LineCol { line, col }` (1-indexed).
- `SourceFile` with `id`, `name`, `source`, `len`, `is_empty`, `line_count`, `line_starts`, O(log L) `line_col`, `line_byte_range`, `line_text`, `offset_of`, `slice`.
- `SourceMap` with `add_file`, `get`, `file`, `files`, `len`, `is_empty`, `line_col`, `slice`.

### `bag-diag` v0.1.0
- `Severity::{Note, Lint, Warning, Error}`.
- `LintKind::{ImplicitClone, ImplicitPointer, MissingPubTypes, StyleMismatch}` (`FromStr`/`Display`).
- `DiagCode(&'static str)` and `codes::{E0001..E0006, E0100..E0105, E0200..E0204, E0300..E0307, E0400..E0403, E0500..E0502, L0001..L0004}`.
- `Label`, `LabelStyle::{Primary, Secondary}`, `Diagnostic` builder API.
- `DiagnosticBag` with `with_strict(bool)` lint-to-error promotion and `render_all`.
- `render_diagnostic(&Diagnostic, &SourceMap)` and `render_all(&[Diagnostic], &SourceMap)`.

### `bag-token` v0.1.0
- `BlockStyle::{Indent, Braces}` (`FromStr`/`Display`).
- Compact `Copy` `Token { kind, span }` (`size_of::<Token>() <= 16`).
- `TokenKind` covering style-agnostic `BlockOpen`, `BlockClose`, `Newline`, `StylePragma(BlockStyle)`,
  `Eof`, zero-copy literals + structured f-string tokens (`FStringStart`/`Text`/`ExprStart`/
  `FormatSpec`/`ExprEnd`/`End`), all v0 keywords (`lookup_keyword`), operators, and delimiters.

### `bag-ast` v0.1.0
- `Symbol(u32)` and `Interner`.
- Arena handles `ExprId`, `StmtId`, `TypeId`, `PatternId`, `ItemId` and `AstArena`.
- Full v0 grammar coverage: `Module`, `Visibility`, `Block`, `GenericParam`, `SelfParam`, `Param`,
  `ItemKind::{Fn, Struct, Enum, Protocol, Impl, TypeAlias, Const, Import, InlineRust, Error}`,
  `TypeKind` (incl. `Optional`, `Box`, `Shared`, `List`, `Dict`, `Tuple`, `Fn`, `SelfType`, `Infer`),
  `PatternKind`, `StmtKind` (incl. `Match`, `Try`, `With`, `Spawn`, `Unsafe`, `InlineRust`), and
  `ExprKind` (incl. `FString`, `Slice`, `Range`, `ListComp`, `DictComp`, `MatchExpr`, `Block`,
  `TryPropagate`, `Cast`, `Spawn`, `Unsafe`, `InlineRust`).

### `bag-bir` v0.1.0
- IDs: `StructId`, `EnumId`, `ProtocolId`, `FnId`, `LocalId`, `TypeParamId`.
- `BorrowMode::{Owned, SharedRef, MutRef}`.
- `SmartPtrKind::{None, Box, Rc, RcRefCell, Arc, ArcMutex, ArcRwLock}`.
- `DeriveKind::{Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default}`, `TraitBound`,
  `GenericParam`, `BirType` (default `BirType::int() == BirType::I32`; includes `Opaque`).
- `BirModule`, `BirImport`, `BirConst`, `BirStruct`, `BirEnum`, `BirProtocol`, `BirImpl`, `BirFn`,
  `BirParam`, `BirLocal`, `BirPlace`, `BirPattern`, `BirStmt`/`BirStmtKind` (incl. `Break`,
  `Continue`, `WithScope`), `BirExpr`/`BirExprKind` (with explicit `Move`, `Copy`, `Borrow`,
  `MutBorrow`, `Clone { implicit }`, `WrapPtr`, `UnwrapPtr`, `Some`, `Ok`, `Err`, `TryPropagate`,
  `Raise`, `Range`, `IfExpr`, `Block`, `Spawn`, `UnsafeBlock`, `InlineRust`), and `BirCallee`
  (`Fn`, `Builtin`, `External`, `Method`).
- `BagiInterface` (`BagiInterface::from_module`, deterministic `Display`).
- Deterministic pretty-printer (`pretty_print`, `format_type`, `format_expr`, `Display` impls).
- Ergonomic builders (`builder::ModuleBuilder`, `builder::FnBuilder`, `expr_*` helpers).

### Cross-Lane Handoff Contracts (Lane C -> Lane D)
- `bag-resolve`: `DefId`, `DefKind`, `DefInfo`, `ResolvedModule` (`defs`, `top_level_defs`,
  `item_defs`, `decl_defs`, `local_intro_stmts`, `expr_resolutions`, `pattern_resolutions`,
  `type_resolutions`).
- `bag-types`: `FnSig`, `StructTypeInfo`, `EnumTypeInfo`, `TypedModule` (`expr_types`,
  `pattern_types`, `def_types`, `fn_sigs`, `structs`, `enums`, `call_type_args`,
  `method_resolutions`, `auto_try_exprs`, `interface`).

---

## v0.2.0 — Phase M6-0 Stdlib Registry, Closures & Multi-Module Contracts

### `bag-ast` v0.2.0 (Additive)
- `ExprKind::Lambda { params: Vec<Param>, ret_ty: Option<TypeId>, body: ExprId }` for pipe
  (`|x| expr`, `|x: int| -> int: ...`) and `fn(x) => expr` closure expressions.

### `bag-bir` v0.2.0 (Additive)
- `BirType::Named { name: String, type_args: Vec<BirType> }` for generic & concrete `bag-std` /
  external named types (`Path`, `Duration`, `Set[T]`, `Sender[T]`, `IoError`, `JsonError`, etc.),
  plus helper constructors `BirType::named`, `BirType::type_param`, `BirType::fn_ptr`.
- `BirExprKind::Closure { params: Vec<(LocalId, String, BirType)>, ret_ty: BirType, body: Box<BirExpr>, is_move: bool }`
  for capturing and non-capturing closures, plus `BirCallee::Value(Box<BirExpr>)` for indirect calls.
- `BirExprKind::ExternalPath(String)` for external stdlib/crate constants and path values.

### `bag-std-registry` v0.1.0 (New Contract Crate)
- Table-driven standard library specification crate (`StdRegistry::global()`, `StdModuleSpec`,
  `StdTypeSpec` with `is_copy`/`is_clone`/`is_debug`/`is_send`/`iter_elem`/`contains_elem`,
  `StdFieldSpec`, `StdFnSpec`, `StdMethodSpec`, `StdParamSpec` with `is_static_closure`,
  `StdConstSpec`, plus helpers `ty_param`, `ty_named`, `ty_fn`, `error_type_spec`).
- Pre-split domain registry modules (`core.rs`, `os_fs.rs`, `collections.rs`, `sync_net.rs`,
  `data.rs`, `text_util.rs`, `http.rs`) with automatic module & type merging by name.

### Cross-Lane M6 Handoff Contracts
- `bag-resolve`: `ImportTarget` enum and `ResolvedModule::import_targets` mapping imported `DefId`s
  to `StdRoot`, `StdModule`, `StdItem`, `RustRoot`, `RustCrate`, `RustItem`, `LocalModule`, or `LocalItem`.
- `bag-codegen-rust`: `CodegenConfig::link_extern_bag_std: bool` (links cached `libbag_std.rlib`
  when `true`; preserves `EMBEDDED_PRELUDE` fallback when `false`).

---

## v0.3.0 — Phase M7-0 Async/Await, Declarative Operator Overloading & Tokio Hook

### `bag-diag` v0.3.0 (Additive)
- `codes::E0308`: `await` used outside of an `async def` function.

### `bag-token` v0.3.0 (Additive)
- `TokenKind::KwAsync` (`"async"`) and `TokenKind::KwAwait` (`"await"`), registered in
  `TokenKind::lookup_keyword`, `TokenKind::is_keyword`, `TokenKind::as_str`, and `bag-lexer`'s
  zero-collision keyword hash table.

### `bag-ast` v0.3.0 (Additive)
- `FnDecl::is_async: bool` for `async def` functions and methods (both indent and `{}` brace styles).
- `ExprKind::Await { expr: ExprId }` for prefix `await <expr>` expressions.

### `bag-bir` v0.3.0 (Additive)
- `BirFn::is_async: bool` and `FnBuilder::set_async(bool)`.
- `BirType::Future(Box<BirType>)` and `BirType::future(output)`.
- `BirExprKind::Await { inner: Box<BirExpr> }` and `builder::expr_await(inner, output_ty)`.
- `BagiFn::is_async: bool` emitting `pub async def ...` in `.bagi` interfaces.

### `bag-std-registry` v0.2.0 (Additive)
- `StdOpKind::{Add, Sub, Mul, Div, Neg, Index}` and `StdOpSpec` (`op`, `rhs_ty`, `ret_ty`,
  `rust_fn`, `lhs_mode`, `rhs_mode`, `reverse`) for zero-collision declarative operator overloading
  (forward `Self op rhs`, reverse `rhs op Self`, unary `-Self`, and `Self[idx]`).
- `StdTypeSpec::ops: Vec<StdOpSpec>` and `StdTypeSpec::future_output: Option<BirType>` (enabling
  `await` on custom stdlib futures such as `Task[T]` / `JoinHandle[T]`).
- `StdRegistry` lookup helpers `find_binary_op`, `find_unary_op`, `find_index_op`,
  `find_op_by_rust_path`, and `canonical_op_rust_path`.
- Pre-split isolated M7 domain modules (`async_rt.rs`, `ndarray.rs`, `dataframe.rs`, `parallel.rs`)
  in both `bag-std-registry` and `runtime/bag-std`.

### Cross-Lane M7 Handoff Contracts
- `bag-types`: `FnSig::is_async: bool`; calling an `async def` returns `Future[T]` (or
  `Future[Result[T, E]]`); `await` unwraps `Future[U]` / `future_output` and auto-propagates
  `raises E` (`auto_try_exprs`) or reports `E0304`/`E0308`/`E0300`.
- `bag-ownership`: forces non-`self` parameters of `async def` functions (`func.is_async`) to
  `BorrowMode::Owned` so generated `async fn` futures own arguments across `.await` points.
- `bag-codegen-rust`: `AsyncRuntime::{Builtin, Tokio}` in `CodegenConfig` (default `Builtin`);
  `async def main()` lowers to `bag_std::async_rt::block_on(async move { ... })` under `Builtin`
  and `#[tokio::main] async fn main()` under `Tokio`.
- `bag-driver`: `[async] runtime = "builtin" | "tokio"` in `bag.toml`, routing `Tokio` builds
  through `cargo_bridge` with automatic `tokio = { version = "1", features = ["full"] }` injection.
