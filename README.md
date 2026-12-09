# Baguette

**A low-level, GC-free, memory-safe programming language with Python-like (or `{}` brace) syntax, automatic ownership/borrow/pointer inference, optional static typing, `async`/`await`, built-in formatter & LSP, and LLVM/Rust native codegen — built with zero external compiler dependencies.**

- **Two syntax styles, zero compromise:** Write Python-style indentation or C-style `{}` braces (one style per file; mixed styles trigger `E0001`), and convert or format either style losslessly with `bag fmt`.
- **Statically & strongly typed without annotation noise:** Call-graph SCC Hindley-Milner inference resolves concrete types or auto-generalizes functions with trait bounds (`bag explain` and `bag-lsp` reveal everything).
- **Memory-safe without GC or borrow-checker boilerplate:** Infers `mut`, `&T` / `&mut T` / `T` parameter modes, auto-clones (`L0001`), and minimal smart pointers (`Box`, `Rc`, `Rc<RefCell<T>>`, `Arc`, `Arc<Mutex<T>>`, `L0002`).
- **Batteries included (`27 std.*` modules) + `crates.io` interop:** Zero-dependency `std.async` runtime, `std.ndarray` (`NdArray`/`IntArray` with `+`/`-`/`*`/`/` operators & tiled matmul), `std.dataframe` (`DataFrame`/`Series`/`GroupBy`), `std.parallel`, `std.http`, RFC 8259 JSON, Thompson NFA regex, multi-file `.bag` modules, and `bag.toml` `[dependencies]` Cargo bridge.
- **Rust-grade native performance & direct LLVM IR:** Compiles through **BIR** (Baguette's typed mid-level IR) either to Rust + `rustc` (`--release`, 3-stage LLVM PGO via `bag pgo`, optional `--cranelift` debug backend) or directly to verified SSA LLVM IR (`--backend llvm --emit-llvm-ir`), tested across **Windows and Linux** (`x86_64`/`aarch64` GNU & musl).

---

## Quick Taste

### Dual Block Styles (`indent` or `braces`)

Choose indentation or curly braces per file (or enforce one across a project via `bag.toml` / `--style`, with `L0004` on mismatch). Mixing styles or mixing tabs and spaces in the same file is a hard lexer error (`E0001`).

<table>
<tr>
<th>Indent style</th>
<th>Brace style</th>
</tr>
<tr>
<td>

```python
def greet(name: str):
    if name != "":
        print(f"Bonjour, {name}!")
    else:
        print("Bonjour!")

def main():
    greet("Baguette")
```

</td>
<td>

```rust
def greet(name: str) {
    if name != "" {
        print(f"Bonjour, {name}!")
    } else {
        print("Bonjour!")
    }
}

def main() {
    greet("Baguette")
}
```

</td>
</tr>
</table>

---

### Optional Static Typing & Automatic Generics

Type annotations are optional on locals, parameters, return types, and struct fields. Functions are solved bottom-up in call-graph strongly connected components (SCCs) — inferring either concrete types (e.g. `int` = `i32` default) or bounded generics, inspectable anytime with `bag explain`:

```python
def add(a, b):
    return a + b

def main():
    print(add(2, 3))
    print(add(2.0, 3.5))
```

```console
$ bag explain tests/spec/m3_types/auto_generic_add.bag add
def add[T: Add](a: T, b: T) -> T
  generics:
    T: Add
  params:
    a: T [borrow: owned]
    b: T [borrow: owned]
  returns: T
```

If call sites conflict and no valid generalization exists, Baguette emits `E0301` citing the conflicting call sites.

---

### Automatic Ownership, Borrowing & Smart Pointers

`bag-ownership` lowers high-level Baguette code into explicit moves, borrows, clones, and minimal smart pointers while keeping the zero-cost path clean:

```python
# Automatic mutability + borrow inference (passes under --strict with 0 clones)
struct Vec3:
    x: f64
    y: f64
    z: f64

def step(p: Vec3, dt: f64) -> Vec3:
    return Vec3(
        x=p.x * 0.999999 + p.y * dt,
        y=p.y * 0.999999 + p.z * dt,
        z=p.z * 0.999999 - p.x * dt,
    )

def main():
    let p = Vec3(x=1.0, y=0.5, z=-0.25)
    for _ in 0..50000000:
        p = step(p, 0.0000001)
    let mag = p.x * p.x + p.y * p.y + p.z * p.z
    print(f"{mag:.6}")
```

When values are shared or aliased, Baguette inserts the smallest wrapper needed and reports it via lints (which `--strict` promotes to hard errors):

```python
# Single-thread shared mutation -> automatically lowered to Rc<RefCell<Cell>> (L0002)
struct Cell:
    v: int

def main():
    let c = Cell(v=10)
    let a = c
    let b = c
    a.v += 1
    print(b.v)  # prints 11
```

Explicit `box[T]` and `shared[T]` type annotations are also supported and do **not** emit `L0002`.

---

### Errors (`raises E`), Optionals (`T?`), `struct`/`enum`/`match`, `spawn`, `unsafe` & Inline Rust

<table>
<tr>
<th>Error propagation &amp; pattern matching</th>
<th>Concurrency &amp; low-level escape hatches</th>
</tr>
<tr>
<td>

```python
enum ParseErr:
    Empty

def parse_pos(s: str) -> int raises ParseErr:
    if s == "":
        raise ParseErr.Empty
    return 10

def double_parsed(s: str) -> int raises ParseErr:
    return parse_pos(s)  # auto-propagates (`?`)

def maybe_val(ok: bool) -> int?:
    if ok:
        return 42
    return None

def main():
    try:
        let v = double_parsed("10")
        print(f"ok: {v}")
    except ParseErr:
        print("err")

    match maybe_val(true):
        Some(n):
            print(n)
        None:
            print(0)
```

</td>
<td>

```python
struct Counter:
    n: int

def main():
    let c = Counter(n=0)
    let h = spawn:
        c.n += 1   # auto Arc<Mutex<Counter>> (L0002)
    h.join()
    print(c.n)

    unsafe:
        let x = 1
        print(x)

    rust: """println!("from-rust");"""
```

</td>
</tr>
</table>

---

### Async/Await, Numerical Arrays, DataFrames & Parallelism (M7)

<table>
<tr>
<th><code>async def</code> / <code>await</code> &amp; <code>std.async</code></th>
<th><code>std.parallel</code> (<code>std::thread::scope</code>)</th>
</tr>
<tr>
<td>

```python
from std.async import Task, spawn_task, join_all, sleep_ms

async def work(id: int) -> int:
    await sleep_ms(5)
    return id * 10

async def main():
    let tasks: List[Task[int]] = []
    for i in 1..5:
        tasks.push(spawn_task(work(i)))
    let vals = await join_all(tasks)
    print(vals[0] + vals[3])  # 50
```

</td>
<td>

```python
from std.parallel import par_map, par_reduce, par_range_sum

def main():
    let nums = [1, 2, 3, 4, 5]
    let sq = par_map(nums, |x| x * x)
    let total = par_reduce(sq, 0, |a, b| a + b)
    let range_total = par_range_sum(0, 1000, |i| i)
    print(f"{total} {range_total}")  # 55 499500
```

</td>
</tr>
<tr>
<th><code>std.ndarray</code> (operators + broadcasting + matmul)</th>
<th><code>std.dataframe</code> (CSV, filter, GroupBy, <code>to_ndarray</code>)</th>
</tr>
<tr>
<td>

```python
from std.ndarray import NdArray

def main():
    let a = NdArray.from_2d([[1.0, 2.0], [3.0, 4.0]])
    let b = NdArray.from_list([10.0, 20.0])  # broadcasts (2,2)+(2,)
    let c = (2.0 * a + b).matmul(NdArray.eye(2))
    print(f"{c.sum():.1}")  # 80.0
```

</td>
<td>

```python
from std.dataframe import DataFrame

def main() raises CsvError:
    let raw = "dept,score\neng,90.0\neng,100.0\nsales,80.0\n"
    let df = DataFrame.from_csv(raw)
    let means = df.group_by("dept").mean("score")
    let vec = means.column("score").to_ndarray()
    print(f"{means.nrows()} {vec.mean():.1}")  # 2 87.5
```

</td>
</tr>
</table>

> **Optional Tokio mode:** Setting `[async] runtime = "tokio"` in `bag.toml` lowers `async def main()` to `#[tokio::main]` and links `tokio` automatically via `cargo_bridge` — while the default `"builtin"` mode runs on Baguette's zero-dependency multi-threaded work-pool executor.

---

## What Baguette Infers & Enforces

| Feature | Inferred / Lowered Behavior | Diagnostic / Opt-Out |
|---|---|---|
| **Block syntax** | `indent` or `braces` normalized to `BlockOpen`/`BlockClose` | `E0001` on mixed styles or tabs+spaces; `E0006` invalid pragma; `L0004` vs `bag.toml` / `--style` |
| **Static types & generics** | SCC bottom-up Hindley-Milner + inferred `TraitBound`s; `int` = `i32` | `E0301` on conflicting call sites; `L0003` (`missing-pub-types`) |
| **Local mutability** | `let` inferred `mut` iff reassigned, `AugAssign`, or passed `&mut` | Automatic |
| **Parameter `BorrowMode`** | Read-only → `&T` (`&str`), mutated → `&mut T`, consumed → `T` (`async def` params owned) | Inspectable via `bag explain <file> <fn>` |
| **Post-move reuse** | Last use moves; earlier reused non-`Copy` values auto-clone | `L0001` (`implicit-clone`), hard error under `--strict` |
| **Recursive types** | Cycles (e.g. `next: Node?`) wrapped in `Box<T>` | `L0002` (`implicit-pointer`), or use explicit `box[T]` |
| **Single-thread sharing** | Multi-owner values wrapped in `Rc<T>` or `Rc<RefCell<T>>` | `L0002` (`implicit-pointer`), or use explicit `shared[T]` |
| **Cross-`spawn` sharing** | Captured values wrapped in `Arc<T>` / `Arc<Mutex<T>>` / `Arc<RwLock<T>>` | `L0002`; non-`Send`/`Sync` values (e.g. `shared[T]`) fail with `E0403` |
| **Struct stored refs** | Disallowed in v1 (structs own values or hold smart pointers) | `E0307` |
| **Async / await** | `async def` returns `Future[T]`; `await` valid only in `async def` | `E0308` if `await` is used outside `async def` |
| **Fallible calls (`raises E`)** | Auto-`?` inside `raises` functions; `try`/`except` lowers to `match` | `E0304` if unhandled in non-fallible function |
| **Auto-derives & JSON** | `struct`/`enum` derive maximal `Debug, Clone, PartialEq, Eq, Hash, Default` + `.to_json()` / `from_json()` | Automatic |

### Key Diagnostic Codes

- **`E0001`**: Mixed block styles (`indent` vs `braces`) or mixed tabs/spaces in indent mode (`E0006` on invalid `#! style:` pragma)
- **`E0004`**: Invalid numeric literal or integer literal overflow
- **`E0301`**: Cannot infer type / conflicting call sites require an explicit annotation
- **`E0304`**: Unhandled `raises` error or invalid `raise` outside a fallible function
- **`E0307`**: Stored reference inside a struct is not supported in v1
- **`E0308`**: `await` used outside of an `async def` function
- **`E0403`**: Value captured by `spawn` is not thread-safe (`Send`/`Sync`)
- **`L0001`**: `implicit-clone` — automatic `.clone()` inserted on post-move reuse (error under `--strict`)
- **`L0002`**: `implicit-pointer` — automatic `Box`/`Rc`/`Rc<RefCell>`/`Arc`/`Arc<Mutex>`/`Arc<RwLock>` inserted (error under `--strict`)
- **`L0003`**: `missing-pub-types` — unannotated `pub` declaration (opt-in lint)
- **`L0004`**: `style-mismatch` — file block style differs from `bag.toml` or `--style` (error under `--strict`)

---

## Compiler Architecture

Baguette compiles source files through a typed mid-level IR (**BIR**) supporting both Rust + `rustc` codegen (`--backend rust`, PGO, optional `--cranelift`) and direct SSA LLVM IR lowering (`--backend llvm`), alongside zero-dependency formatter (`bag-fmt`) and language server (`bag-lsp`) tooling:

```mermaid
flowchart LR
    SRC[".bag Source<br/>(indent or braces)"] --> LEX["bag-lexer<br/>(SWAR + BlockStyle normalization)"]
    LEX --> PARSE["bag-parser<br/>(Pratt + AstArena)"]
    PARSE --> FMT["bag-fmt<br/>(indent ↔ braces)"]
    PARSE --> RES["bag-resolve<br/>(Names, Imports, Scopes)"]
    RES --> TYP["bag-types<br/>(SCC HM + Async + StdOpSpec + .bagi)"]
    TYP --> LOW["bag-lower<br/>(AST → BIR)"]
    LOW --> OWN["bag-ownership<br/>(Liveness, Borrows, SmartPtrs)"]
    OWN --> LSP["bag-lsp<br/>(Hover, Hints, Diags, Defs)"]
    OWN --> BIR["bag-bir<br/>(Typed Mid-Level IR)"]
    BIR -->|"--backend rust (default)"| CG["bag-codegen-rust<br/>(+ runtime/bag-std)"]
    CG --> RUSTC["rustc / Cargo bridge<br/>(LLVM / PGO / --cranelift)"]
    RUSTC -->|"JSON errors"| DMAP["bag-diagmap<br/>(Span Mapping)"]
    BIR -->|"--backend llvm"| LLVM["bag-codegen-llvm<br/>(Direct SSA .ll + Verifier)"]
```

### Workspace Crates

The workspace has **21 member crates** and **0 external dependencies** (pure Rust standard library):

| Crate | Path | Role |
|---|---|---|
| `bag-span` | [`crates/bag-span`](crates/bag-span) | `FileId`, zero-copy `Span`, `LineCol`, `SourceFile`, `SourceMap` |
| `bag-diag` | [`crates/bag-diag`](crates/bag-diag) | Diagnostics, `E0001`–`E0502` & `L0001`–`L0004` codes, `--strict` promotion, renderer |
| `bag-token` | [`crates/bag-token`](crates/bag-token) | `BlockStyle`, compact `Token`, style-agnostic `BlockOpen`/`BlockClose`/`Newline` |
| `bag-ast` | [`crates/bag-ast`](crates/bag-ast) | String `Interner`, `AstArena`, typed handles (`ExprId`, `StmtId`, `ItemId`, etc.) |
| `bag-bir` | [`crates/bag-bir`](crates/bag-bir) | Typed mid-level IR (`BirModule`), `SmartPtrKind`, `BorrowMode`, `BagiInterface`, pretty-printer |
| `bag-std-registry` | [`crates/bag-std-registry`](crates/bag-std-registry) | Declarative registry of all **27 `std.*` modules**, `StdOpSpec` operators, methods, closures & errors |
| `bag-lexer` | [`crates/bag-lexer`](crates/bag-lexer) | SWAR-accelerated lexer, f-strings, raw strings, style pragma & block normalization |
| `bag-parser` | [`crates/bag-parser`](crates/bag-parser) | Recursive-descent + Pratt expression parser populating `AstArena` (`async def`, `await`, closures) |
| `bag-resolve` | [`crates/bag-resolve`](crates/bag-resolve) | Lexical scopes, cross-module `pub` visibility (`E0203`), multi-file & `rust.*` imports |
| `bag-types` | [`crates/bag-types`](crates/bag-types) | Call-graph SCC HM type/protocol inference, `Future[T]`/`await` (`E0308`), `StdOpSpec`, `raises`, `.bagi` |
| `bag-lower` | [`crates/bag-lower`](crates/bag-lower) | Lowers typed AST to BIR, auto-derives & JSON, `try`/`except`, closures, comprehensions, f-strings |
| `bag-ownership` | [`crates/bag-ownership`](crates/bag-ownership) | Liveness analysis, `is_mut`/`BorrowMode` inference, `'static` closure captures, auto-clone & smart-ptr insertion |
| `bag-codegen-rust` | [`crates/bag-codegen-rust`](crates/bag-codegen-rust) | Emits clean, warning-free single- & multi-module Rust 2021 (`async fn`, Tokio/builtin entry, operators) |
| `bag-codegen-llvm` | [`crates/bag-codegen-llvm`](crates/bag-codegen-llvm) | Direct BIR → SSA LLVM 18+ IR (`.ll`) emitter, built-in IR verifier, Windows/Linux/macOS tool discovery |
| `bag-diagmap` | [`crates/bag-diagmap`](crates/bag-diagmap) | Translates `rustc --error-format=json` diagnostics back to Baguette source spans |
| `bag-fmt` | [`crates/bag-fmt`](crates/bag-fmt) | AST-based formatter & bidirectional `indent` ↔ `braces` converter preserving comments/`//!`/`#! style:` |
| `bag-lsp` | [`crates/bag-lsp`](crates/bag-lsp) | Zero-dependency LSP 3.17 server (`bag-lsp` / `bag lsp`): cross-module defs/hover, inlay hints, operator & async hover |
| `bag-driver` | [`crates/bag-driver`](crates/bag-driver) | `bag` CLI, `bag.toml` manifest (`[dependencies]`, `[async]`), multi-file graph, cached Cargo bridge, PGO |
| `bag-std` | [`runtime/bag-std`](runtime/bag-std) | Zero-dependency stdlib runtime (**27 `std.*` modules**: `async`, `ndarray`, `dataframe`, `parallel`, `http`, OS/FS, JSON/CSV/TOML, regex, sync/net) |
| `bag-spec-runner` | [`crates/bag-spec-runner`](crates/bag-spec-runner) | Conformance test harness executing `tests/spec/**/*.bag` end-to-end |
| `bag-bir-fixtures` | [`tests/bir-fixtures`](tests/bir-fixtures) | Hand-constructed BIR fixtures and `rustc` end-to-end codegen tests |

---

## Standard Library, Multi-File Modules, Examples & Crate Interop

See [`docs/stdlib/README.md`](docs/stdlib/README.md) for the complete reference of all **27 `std.*` modules** (including `std.async`, `std.ndarray`, `std.dataframe`, `std.parallel`), operator overloading, multi-file `.bag` module resolution, and `crates.io` / local / git Rust crate interop.

<table>
<tr>
<th>Stdlib: Collections, Regex &amp; Auto-JSON</th>
<th>Stdlib: Threaded HTTP/1.1 Server &amp; Client</th>
</tr>
<tr>
<td>

```python
from std.collections import Set
from std.iter import filter, map, sorted
from std.regex import Regex

struct User:
    name: str
    roles: [str]

def main():
    let tags = Set[str].new()
    let _ = tags.insert("rust")
    let _ = tags.insert("baguette")
    let upper = map(filter(sorted(tags.to_list()), |s| s.len() > 4), |s| s.to_upper())
    print(upper[0])  # BAGUETTE

    try:
        let re = Regex.compile("^[a-z]+-[0-9]+$")
        print(re.is_match("bag-42"))  # true
    except RegexError as e:
        print(e.message)

    try:
        let u = User(name="Alice", roles=["admin", "dev"])
        let decoded = User.from_json(u.to_json())
        print(f"{decoded.name}:{len(decoded.roles)}")  # Alice:2
    except JsonError as e:
        print(e.message)
```

</td>
<td>

```python
import std.http as http
from std.http import Server, Response

def main():
    try:
        let srv = Server.bind("127.0.0.1:0")
        let addr = srv.local_addr()
        srv.get("/ping", |req| Response.ok(f"pong {req.path}"))
        let h = spawn:
            try:
                srv.serve_one()
            except HttpError as e:
                print(e.message)
        let resp = http.get(f"http://{addr}/ping")
        print(f"{resp.status} {resp.body}")  # 200 pong /ping
        h.join()
    except HttpError as e:
        print(e.message)
```

</td>
</tr>
</table>

Multi-file `.bag` modules and external Rust crates (`bag.toml` `[dependencies]` + `import rust.<crate>`) work natively with `bag check`, `bag build`, and `bag run`:

```python
# src/models/user.bag -> imported via `import models.user as mu` / `from models.user import User`
pub struct User:
    pub name: str
    pub score: int
    pub def summary(self) -> str:
        return f"{self.name}: {self.score}"
```

```toml
# bag.toml -> triggers cached Cargo bridge when [dependencies] is non-empty (or [async] runtime = "tokio")
[package]
name = "interop-app"
version = "0.1.0"

[dependencies]
rusqlite = { version = "0.32", features = ["bundled"], shim = "shims/rusqlite.bagi" }
```

### Included Examples

- [`examples/ml_linear_regression.bag`](examples/ml_linear_regression.bag): Zero-dependency gradient-descent linear regression using `std.ndarray` (`NdArray.linspace`, `reshape`, `matmul`, `transpose`, `+`, `-`, `*`, `.mean()`). Run with `bag run --release examples/ml_linear_regression.bag`.
- [`examples/sqlite_app/`](examples/sqlite_app/README.md): Full `crates.io` interop demo linking `rusqlite` `0.32` (`bundled`) with a typed [`shims/rusqlite.bagi`](examples/sqlite_app/shims/rusqlite.bagi) interface shim. Check offline with `bag check examples/sqlite_app` or run with `bag run examples/sqlite_app`.

---

## Getting Started

### Prerequisites

- **Rust toolchain** (`rustc >= 1.80`, `cargo`)
- Supported hosts: **Linux** (`x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `musl`), **Windows** (`x86_64`/`aarch64` MSVC), and **macOS** (`x86_64`/`aarch64` Darwin)

### Build the `bag` Compiler CLI & `bag-lsp`

```bash
cargo build --release -p bag-driver -p bag-lsp
# Binaries are at target/release/bag and target/release/bag-lsp (.exe on Windows)
```

### CLI Commands

```bash
# Run a Baguette program
bag run hello.bag

# Compile an optimized release binary and emit intermediate artifacts
bag build --release --emit-rust --emit-bir --emit-bagi program.bag

# Emit verified SSA LLVM IR directly from BIR (no rustc involved), or via rustc --emit=llvm-ir
bag build --backend llvm --emit-llvm-ir program.bag
bag build --backend rust --emit-llvm-ir --release program.bag

# Use Cranelift for fast debug builds (nightly + rustc-codegen-cranelift-preview; falls back cleanly on stable)
bag build --cranelift program.bag

# Profile-Guided Optimization: manual stages or turnkey 3-stage workflow
bag build --pgo-generate=pgo-raw program.bag
bag build --pgo-use=merged.profdata program.bag
bag pgo program.bag -o program -- --workload-arg

# Format files or convert between indent and brace styles
bag fmt src/ --style braces --pragma
bag fmt src/ --check

# Launch the Language Server Protocol server over stdio (or run `bag-lsp` directly)
bag lsp

# Typecheck and run ownership analysis without linking a binary
bag check program.bag --strict

# Inspect inferred types, generic bounds, borrow modes, and raises clauses
bag explain program.bag my_function

# Discover and run Baguette tests in a directory
bag test tests/
```

`bag.toml` also supports `[profile.dev]` (`codegen-backend = "cranelift"`), `[profile.release]` (`pgo = true`, `backend = "rust" | "llvm"`, `target-cpu`), and `[async]` (`runtime = "builtin" | "tokio"`).

### Run the Workspace Test Suite & Benchmarks

```bash
# Run all 326 unit/integration tests and all 149 spec conformance tests
cargo test --workspace

# Lint the entire workspace (0 warnings enforced; CI runs on ubuntu-latest & windows-latest)
cargo clippy --workspace --all-targets -- -D warnings

# Run lexer and parser throughput benchmarks
cargo run --release -p bag-lexer --example bench_lexer
cargo test --release -p bag-parser synthetic_throughput_smoke -- --nocapture

# Run Baguette vs rustc -O runtime parity benchmarks (Linux/macOS/Git Bash)
./bench/run_benchmarks.sh
```

```powershell
# Run Baguette vs rustc -O runtime parity benchmarks (Windows PowerShell)
.\bench\run_benchmarks.ps1
```

Cross-platform CI runs automatically via [`.github/workflows/ci.yml`](.github/workflows/ci.yml) on `ubuntu-latest` and `windows-latest`, with consistent LF/CRLF rules enforced in [`.gitattributes`](.gitattributes).

---

## Verified Performance & Benchmarks

Measured on `main` (`aa47be1`) against `rustc 1.98.1 (48a229cea 2026-09-01)` with `--release` (`-C opt-level=3 -C lto=fat -C codegen-units=1 -C panic=abort`):

- **Workspace test suite:** **326** unit/integration tests + **149 / 149** active `.bag` conformance specs passing on `main` (`0` pending, `0` failures, `0` Clippy warnings)
- **External compiler dependencies:** **0**
- **Lexer & parser throughput (measured on `main` `aa47be1`):**
  - **Lexer (`bench_lexer`, release):** **~1.02–1.03 GB/s** on 64 KB chunked corpora (`1.022 GB/s` indent, `1.027 GB/s` braces; `0.573 GB/s` indent / `0.721 GB/s` braces on single 8.4 MB buffer)
  - **Parser (`synthetic_throughput_smoke`, release):** **~3.45M lines/s** (`3,449,644 lines/s`, 20,000-line token stream into `AstArena`)

### Runtime Parity vs `rustc -O` (`.\bench\run_benchmarks.ps1 -Suite all`, 5 iterations, 1 warmup)

| Benchmark | Suite | `rustc -O` Median | Baguette `--release` Median | Overhead | Status |
|---|---|---|---|---|---|
| `fib_rec` (`fib(40)`) | Core | `284.356 ms` | `279.032 ms` | `-1.87%` | PASS |
| `sieve` (primes `< 2,000,000`) | Core | `11.771 ms` | `10.857 ms` | `-7.76%` | PASS |
| `struct_transform` (50M `Vec3` steps)¹ | Core | `450.949 ms` | `134.501 ms` | `-70.17%` | PASS |
| `vec_sum` (10M `i64` comprehension + sum) | Core | `26.356 ms` | `26.391 ms` | `+0.13%` | PASS |
| `m7_async_fanout` (`25,000` steps × `1,000` tasks) | M7 | `15.335 ms` | `15.758 ms` | `+2.76%` | PASS |
| `m7_dataframe_etl` (`100,000`-row filter + GroupBy) | M7 | `20.636 ms` | `21.34 ms` | `+3.41%` | PASS |
| `m7_matmul` (`10×` `256×256` `f64` matmul) | M7 | `35.344 ms` | `36.272 ms` | `+2.63%` | PASS |
| `m7_par_map_sum` (`0..150,000,000` parallel map-reduce) | M7 | `40.344 ms` | `35.128 ms` | `-12.93%` | PASS |

> ¹ *Transparency note:* [`bench/programs/struct_transform.rs`](bench/programs/struct_transform.rs) marks `fn step` with `#[inline(never)]` so LLVM cannot fold the 50M-iteration loop into a constant, whereas Baguette's emitted Rust (`fn step(p: &Vec3, dt: f64) -> Vec3`) has no `#[inline(never)]`, allowing LLVM to inline `step` inside the loop alongside `-C panic=abort`. Both programs execute the exact same 50M steps and output `0.000000`.

See [`bench/README.md`](bench/README.md) for benchmark rules and instructions for both `./bench/run_benchmarks.sh` and `.\bench\run_benchmarks.ps1`.

---

## Roadmap

- [x] **M0:** Frozen contract crates (`bag-span`, `bag-diag`, `bag-token`, `bag-ast`, `bag-bir`), workspace layout, spec runner, docs
- [x] **M1:** Dual-style lexer/parser (`indent` & `{}` braces), basics, CLI (`build`/`run`/`check`/`explain`/`test`)
- [x] **M2:** Structs, enums, pattern matching, f-strings, comprehensions, auto-derives, `BorrowMode`/`mut` inference, auto-clone (`L0001`), minimal `Box`/`Rc`/`Rc<RefCell>` insertion (`L0002`)
- [x] **M3:** Call-graph SCC type & generic bound inference, protocols, `T?`, `raises E` & `try`/`except`, `.bagi` interfaces
- [x] **M4:** Modules & imports, `const`, `with` RAII, `spawn` + `Arc`/`Arc<Mutex>` (`E0403`), `unsafe:` & inline `rust: """..."""`, release parity benchmarks
- [x] **M5:** `bag fmt` (bidirectional indent ↔ braces formatter), `bag-lsp` / `bag lsp` zero-dependency LSP 3.17 server, 3-stage LLVM PGO (`bag pgo`, `--pgo-generate`, `--pgo-use`), `--cranelift` debug backend integration, and direct BIR → LLVM IR backend (`bag-codegen-llvm` / `--backend llvm --emit-llvm-ir`)
- [x] **M6:** Zero-dependency standard library (`bag-std-registry` + `bag-std`: 23 initial `std.*` modules covering OS/FS/process/time, `Set`/`Deque`/`Heap`/`BTreeMap`/`std.iter`/`str`, `std.sync`/`std.net`, RFC 8259 `std.json` + auto-derived JSON + `std.csv`/`std.toml`, Thompson NFA `std.regex`/`std.rand`/`std.hash`/`std.encoding`/`std.cli`/`std.log`, and threaded `std.http` client/server), multi-file `.bag` module graph + `.bagi` cross-module checking + `pub mod` emission, and `crates.io` / local / git Rust crate interop via `bag.toml` `[dependencies]` + cached Cargo bridge + `.bagi` shims — [`docs/stdlib/README.md`](docs/stdlib/README.md)
- [x] **M7:** First-class `async def`/`await` + `Future[T]` (`E0308`) with zero-dependency work-pool `std.async` runtime & optional `[async] runtime = "tokio"` bridge, declarative `StdOpSpec` operator overloading (`+`, `-`, `*`, `/`, unary `-`, `a[i]`), `std.ndarray` (`NdArray`/`IntArray` with NumPy broadcasting & tiled `matmul`/`par_matmul`), `std.dataframe` (`DataFrame`/`Series`/`Row`/`GroupBy`/joins + `Series.to_ndarray()`), `std.parallel` scoped thread-pool data parallelism, `bag-lsp` async/operator/cross-module intelligence + `bag-fmt` closure/async formatting, `examples/` (`ml_linear_regression.bag`, `sqlite_app`), full Linux + Windows portability (`bench/run_benchmarks.sh`, `.gitattributes`, CI), and M7 parity benchmarks

---

## License

Dual-licensed under [MIT OR Apache-2.0](Cargo.toml).
