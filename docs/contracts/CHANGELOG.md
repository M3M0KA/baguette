# Frozen Contract Crates — CHANGELOG & RFC Process

This file tracks all API versions of Baguette's five **frozen contract crates**:

- `bag-span`
- `bag-diag`
- `bag-token`
- `bag-ast`
- `bag-bir`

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
- `SourceFile` with O(log L) `line_col`, `line_byte_range`, `line_text`, `offset_of`, `slice`.
- `SourceMap` with `add_file`, `get`, `file`, `files`, `line_col`, `slice`.

### `bag-diag` v0.1.0
- `Severity::{Note, Lint, Warning, Error}`.
- `LintKind::{ImplicitClone, ImplicitPointer, MissingPubTypes, StyleMismatch}` (`FromStr`/`Display`).
- `DiagCode(&'static str)` and `codes::{E0001..E0502, L0001..L0004}`.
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
  `ExprKind` (incl. `FString`, `ListComp`, `DictComp`, `TryPropagate`, `Cast`, `Spawn`, `Unsafe`).

### `bag-bir` v0.1.0
- IDs: `StructId`, `EnumId`, `ProtocolId`, `FnId`, `LocalId`, `TypeParamId`.
- `BorrowMode::{Owned, SharedRef, MutRef}`.
- `SmartPtrKind::{None, Box, Rc, RcRefCell, Arc, ArcMutex, ArcRwLock}`.
- `DeriveKind`, `TraitBound`, `GenericParam`, `BirType` (default `BirType::int() == BirType::I32`).
- `BirModule`, `BirConst`, `BirStruct`, `BirEnum`, `BirProtocol`, `BirImpl`, `BirFn`, `BirParam`,
  `BirLocal`, `BirPlace`, `BirPattern`, `BirStmt`/`BirStmtKind`, `BirExpr`/`BirExprKind` (with
  explicit `Move`, `Copy`, `Borrow`, `MutBorrow`, `Clone { implicit }`, `WrapPtr`, `UnwrapPtr`,
  `TryPropagate`, `Raise`, `Spawn`, `UnsafeBlock`, `InlineRust`).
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

### `bag-bir` v0.2.0 (Additive)
- `BirType::Named { name: String, type_args: Vec<BirType> }` for generic & concrete `bag-std` /
  external named types (`Path`, `Duration`, `Set[T]`, `Sender[T]`, `IoError`, `JsonError`, etc.),
  plus helper constructors `BirType::named`, `BirType::type_param`, `BirType::fn_ptr`.
- `BirExprKind::Closure { params: Vec<(LocalId, String, BirType)>, ret_ty: BirType, body: Box<BirExpr>, is_move: bool }`
  for capturing and non-capturing closures.
- `BirExprKind::ExternalPath(String)` for external stdlib/crate constants and path values.

### `bag-std-registry` v0.1.0 (New Contract Crate)
- Table-driven standard library specification crate (`StdRegistry::global()`, `StdModuleSpec`,
  `StdTypeSpec` with `is_copy`/`is_clone`/`is_debug`/`is_send`/`iter_elem`/`contains_elem`,
  `StdFieldSpec`, `StdFnSpec`, `StdMethodSpec`, `StdParamSpec` with `is_static_closure`,
  `StdConstSpec`).
- Pre-split domain registry modules (`core.rs`, `os_fs.rs`, `collections.rs`, `sync_net.rs`,
  `data.rs`, `text_util.rs`, `http.rs`) with automatic module & type merging by name.

### Cross-Lane M6 Handoff Contracts
- `bag-resolve`: `ImportTarget` enum and `ResolvedModule::import_targets` mapping imported `DefId`s
  to `StdRoot`, `StdModule`, `StdItem`, `RustRoot`, `RustCrate`, `RustItem`, `LocalModule`, or `LocalItem`.
- `bag-codegen-rust`: `CodegenConfig::link_extern_bag_std: bool` (links cached `libbag_std.rlib`
  when `true`; preserves `EMBEDDED_PRELUDE` fallback when `false`).
