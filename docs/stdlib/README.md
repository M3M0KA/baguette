# Baguette Standard Library, Multi-File Modules & Rust Crate Interop

Baguette ships a zero-external-dependency standard library (**27 `std.*` modules** implemented purely on Rust's `std` in [`runtime/bag-std`](../../runtime/bag-std) and registered declaratively in [`crates/bag-std-registry`](../../crates/bag-std-registry)), declarative operator overloading (`StdOpSpec`), full multi-file `.bag` module compilation, and seamless `crates.io` / local Rust crate interoperability via `bag.toml`.

---

## Prelude & Standard Error Types (`std.errors`)

Available automatically in every Baguette file without explicit imports:

- **Builtins:** `print`, `println`, `len`, `range`, `Some`, `None`, `Ok`, `Err`
- **Standard Errors (`std.errors`):** `IoError`, `ParseError`, `JsonError`, `NetError`, `RegexError`, `HttpError`, `ProcessError`, `CsvError`, `TomlError`
  - Every error type exposes `message: str`, `ErrType.new(message: str) -> ErrType`, and `.to_string() -> str`.
- **Auto-derived JSON methods:** every user `struct` and `enum` supports `.to_json() -> str` and `Type.from_json(s: str) -> Type raises JsonError`.

---

## `std.*` Module Index (27 Modules)

| Module | Purpose | Key Types & Functions |
|---|---|---|
| `std.errors` | Standard raised error types | `IoError`, `ParseError`, `JsonError`, `NetError`, `RegexError`, `HttpError`, `ProcessError`, `CsvError`, `TomlError` |
| `std.fs` | Filesystem & stderr I/O | `read`, `write`, `append`, `exists`, `read_lines`, `create_dir`, `create_dir_all`, `remove_file`, `remove_dir_all`, `copy`, `rename`, `read_dir`, `walk`, `is_file`, `is_dir`, `file_size`, `temp_dir`, `eprint` |
| `std.path` | Cross-platform paths | `Path` (`new`, `join`, `parent`, `file_name`, `stem`, `extension`, `exists`, `is_file`, `is_dir`, `as_str`, `with_extension`) |
| `std.env` | Process environment & args | `args`, `var`, `set_var`, `remove_var`, `vars`, `current_dir`, `home_dir` |
| `std.os` | Host OS inspection | `platform`, `arch`, `pid`, `exit`, `cpus` |
| `std.process` | Subprocess execution | `ProcessOutput` (`status`, `success`, `stdout`, `stderr`), `run`, `shell` |
| `std.time` | Monotonic clocks & wall time | `Duration` (`from_millis`, `from_secs`, `as_millis`, `as_secs_f64`), `Instant` (`now`, `elapsed_ms`, `elapsed`), `sleep_ms`, `sleep`, `unix_timestamp_secs`, `unix_timestamp_ms` |
| `std.collections` | Generic collections & `str` methods | `Set[T]`, `Deque[T]`, `Heap[T]`, `BTreeMap[K, V]`, plus `str` extension methods |
| `std.iter` | Functional sequence helpers | `enumerate`, `zip`, `sorted`, `reversed`, `sum_int`, `sum_f64`, `map`, `filter`, `any`, `all`, `chunks`, `fold` |
| `std.math` | Math functions & constants | `min`, `max`, `abs`, `sqrt`, `sin`, `cos`, `tan`, `asin`, `acos`, `atan`, `atan2`, `ln`, `log10`, `log2`, `exp`, `floor`, `ceil`, `round`, `pow_f64`, `abs_f64`, `clamp_int`, `clamp_f64`, `PI`, `E`, `TAU` |
| `std.parse` | Checked primitive parsing | `parse_int`, `parse_i64`, `parse_f64`, `parse_bool` (`raises ParseError`) |
| `std.sync` | Thread sync & channels | `channel[T]`, `Sender[T]`, `Receiver[T]`, `AtomicInt`, `AtomicBool`, `Barrier` |
| `std.net` | TCP & UDP sockets | `TcpListener`, `TcpStream`, `UdpSocket` (`raises NetError`) |
| `std.json` | RFC 8259 JSON parser/writer | `JsonValue`, `parse`, `stringify`, `stringify_pretty` (`raises JsonError`) |
| `std.csv` | RFC 4180 CSV parser/writer | `parse`, `parse_with_header`, `stringify` (`raises CsvError`) |
| `std.toml` | General TOML parser | `TomlValue`, `parse` (`raises TomlError`) |
| `std.regex` | Linear-time Thompson NFA regex | `Regex` (`compile`, `is_match`, `find`, `find_all`, `replace_all`, `split`) |
| `std.rand` | `Xoshiro256++` PRNG | `Rng` (`seeded`, `new`, `next_int`, `range`, `next_f64`, `next_bool`), `randint`, `random`, `shuffle`, `choice` |
| `std.hash` | Digests & UUIDs | `sha256` (FIPS 180-4), `fnv1a`, `uuid_v4` |
| `std.encoding` | Hex, Base64 & URL codecs | `hex_encode`, `hex_decode`, `base64_encode`, `base64_decode`, `url_encode`, `url_decode` |
| `std.cli` | CLI flag & option parser | `ArgParser`, `ParsedArgs` |
| `std.log` | Leveled stderr logging | `set_level`, `debug`, `info`, `warn`, `error` |
| `std.http` | HTTP/1.1 client & threaded server | `get`, `post`, `post_json`, `request`, `Request`, `Response`, `Server` |
| `std.async` | Multi-threaded async runtime, timers, channels & TCP | `Task[T]`, `AsyncSender[T]`, `AsyncReceiver[T]`, `AsyncTcpListener`, `AsyncTcpStream`, `block_on`, `spawn_task`, `join_all`, `sleep_ms`, `yield_now`, `timeout_ms`, `worker_threads`, `async_channel` |
| `std.ndarray` | Contiguous numerical arrays & tiled linear algebra | `NdArray` (`f64`), `IntArray` (`i32`), module/static constructors, `+`/`-`/`*`/`/`/`-x`/`a[i]` operators, activations, reductions, `dot`, `matmul`, `par_matmul` |
| `std.dataframe` | Columnar DataFrames, Series & GroupBy analytics | `DataFrame`, `Series` (operators + `to_ndarray()`), `Row`, `GroupBy`, CSV/JSON I/O, `inner_join`, `left_join` |
| `std.parallel` | Scoped thread-pool data parallelism | `num_threads`, `par_map`, `par_filter`, `par_reduce`, `par_map_reduce`, `par_for_each`, `par_sort`, `par_sum_int`, `par_sum_f64`, `par_any`, `par_all`, `par_range_sum` |

---

## Domain Reference

### OS, Filesystem, Process & Time

- **`std.path` (`Path`):** `Path.new(s)` -> `.join(part)`, `.parent() -> Path?`, `.file_name() -> str?`, `.stem() -> str?`, `.extension() -> str?`, `.with_extension(ext)`, `.exists()`, `.is_file()`, `.is_dir()`, `.as_str()`.
- **`std.fs`:** `read(path)`, `write(path, contents)`, `append(path, contents)`, `exists(path)`, `read_lines(path)`, `create_dir(path)`, `create_dir_all(path)`, `remove_file(path)`, `remove_dir_all(path)`, `copy(src, dst) -> i64`, `rename(src, dst)`, `read_dir(path) -> List[str]`, `walk(path) -> List[str]`, `is_file(path)`, `is_dir(path)`, `file_size(path) -> i64`, `temp_dir() -> str`, `eprint(msg)`. Fallible functions raise `IoError`.
- **`std.env` & `std.os`:** `env.args()`, `env.var(k) -> str?`, `env.set_var(k, v)`, `env.remove_var(k)`, `env.vars() -> Dict[str, str]`, `env.current_dir() raises IoError`, `env.home_dir() -> str?`; `os.platform()`, `os.arch()`, `os.pid()`, `os.exit(code)`, `os.cpus()`.
- **`std.process`:** `run(program, args)` and `shell(cmd)` (`cmd /C` on Windows, `sh -c` on Unix) return `ProcessOutput` (`status: i32`, `success: bool`, `stdout: str`, `stderr: str` fields and methods) or raise `ProcessError`.
- **`std.time`:** `Duration.from_millis(ms)` / `Duration.from_secs(s)` (`as_millis()`, `as_secs_f64()`), `Instant.now()` (`elapsed_ms()`, `elapsed()`), `sleep_ms(ms)`, `sleep(d)`, `unix_timestamp_secs()`, `unix_timestamp_ms()`.

### Collections, Iteration, Math, Parsing & `str`

- **`std.collections`:**
  - `Set[T]` (`HashSet`): `Set[T].new()`, `insert(v)`, `remove(v)`, `contains(v)`, `len()`, `is_empty()`, `clear()`, `union(other)`, `intersection(other)`, `to_list()`; supports `for x in s:` and `x in s` / `x not in s`.
  - `Deque[T]` (`VecDeque`): `Deque[T].new()`, `push_front(v)`, `push_back(v)`, `pop_front()`, `pop_back()`, `front()`, `back()`, `len()`, `is_empty()`, `contains(v)`, `for x in d:`.
  - `Heap[T]` (max-heap `BinaryHeap`): `Heap[T].new()`, `push(v)`, `pop()`, `peek()`, `len()`, `is_empty()`, `contains(v)`, `for x in h:`.
  - `BTreeMap[K, V]`: `BTreeMap[K, V].new()`, `insert(k, v)`, `get(k)`, `remove(k)`, `contains_key(k)`, `contains(k)`, `keys()`, `values()`, `len()`, `is_empty()`, `for (k, v) in m:`, `k in m`.
- **`str` extension methods:** `replace(from, to)`, `starts_with(pat)`, `ends_with(pat)`, `contains(pat)`, `to_lower()`, `to_upper()`, `lines() -> List[str]`, `split(sep) -> List[str]`, `trim()`, `repeat(n)`.
- **`std.iter`:** `enumerate`, `zip`, `sorted`, `reversed`, `sum_int`, `sum_f64`, `map`, `filter`, `any`, `all`, `chunks`, `fold`.
- **`std.math`:** `min`, `max`, `abs`, `sqrt`, `sin`, `cos`, `tan`, `asin`, `acos`, `atan`, `atan2`, `ln`, `log10`, `log2`, `exp`, `floor`, `ceil`, `round`, `pow_f64`, `abs_f64`, `clamp_int`, `clamp_f64`, constants `PI`, `E`, `TAU`.
- **`std.parse`:** `parse_int(s) -> int`, `parse_i64(s) -> i64`, `parse_f64(s) -> f64`, `parse_bool(s) -> bool` (all raise `ParseError`).

### Concurrency & Networking (`std.sync`, `std.net`)

- **`std.sync`:**
  - `channel[T]() -> (Sender[T], Receiver[T])`: `Sender` (`Clone + Send`: `send(val) raises IoError`, `clone_sender()`), `Receiver` (`Send`: `recv() -> T raises IoError`, `try_recv() -> T?`).
  - `AtomicInt.new(v)` (`load`, `store`, `fetch_add`, `fetch_sub`, `swap`), `AtomicBool.new(v)` (`load`, `store`, `swap`), `Barrier.new(n)` (`wait() -> bool`).
- **`std.net`:**
  - `TcpListener.bind(addr)` (`local_addr()`, `accept() -> TcpStream`), `TcpStream.connect(addr)` (`write_str`, `read_to_string`, `read_line`, `shutdown_write`, `peer_addr`, `set_read_timeout_ms`), `UdpSocket.bind(addr)` (`local_addr`, `send_to`, `recv_from_str() -> (str, str)`, `set_read_timeout_ms`). All raise `NetError`.

### Async/Await & `std.async`

Baguette supports first-class `async def` functions (`Future[T]` / `Future[Result[T, E]]`) and `await <expr>` (enforcing `E0308` outside `async def`). `async def main()` runs on the zero-dependency `std.async` work-pool executor by default (`[async] runtime = "builtin"`), or on Tokio when `[async] runtime = "tokio"` is configured in `bag.toml`:

- **Runtime & scheduling functions:**
  - `block_on[T](fut: Future[T]) -> T`: drives a future to completion on the built-in executor.
  - `spawn_task[T](fut: Future[T]) -> Task[T]`: spawns an async task onto the multi-threaded `OnceLock` work-pool (`available_parallelism().max(2)` workers).
  - `join_all[T](tasks: List[Task[T]]) -> Future[List[T]]`: awaits all spawned tasks concurrently and returns results in task order.
  - `sleep_ms(ms: i64) -> Future[()]`: non-blocking sleep backed by a dedicated timer wheel (`BinaryHeap` + `Condvar`).
  - `yield_now() -> Future[()]`: yields execution back to the task scheduler.
  - `timeout_ms[T](ms: i64, fut: Future[T]) -> Future[T] raises IoError`: resolves `fut` or raises `IoError("timed out")` after `ms` milliseconds.
  - `worker_threads() -> i32`: returns the executor worker thread count.
- **Types:**
  - `Task[T]` (`Send`, non-`Clone`, `future_output: Some(T)`): supports `await task` and `task.is_finished() -> bool`.
  - `async_channel[T]() -> (AsyncSender[T], AsyncReceiver[T])`:
    - `AsyncSender[T]` (`Clone + Send`): `send(val) -> Future[()] raises IoError`, `try_send(val) raises IoError`, `clone_sender() -> AsyncSender[T]`, `close()`.
    - `AsyncReceiver[T]` (`Send`, non-`Clone`): `recv() -> Future[T] raises IoError`, `try_recv() -> T?`.
  - `AsyncTcpListener` (`Send`, non-`Clone`, `IoPool`-backed): `AsyncTcpListener.bind(addr) -> Future[AsyncTcpListener] raises NetError`, `local_addr() -> str raises NetError`, `accept() -> Future[AsyncTcpStream] raises NetError`.
  - `AsyncTcpStream` (`Send`, non-`Clone`, `IoPool`-backed): `AsyncTcpStream.connect(addr) -> Future[AsyncTcpStream] raises NetError`, `write_str(data) -> Future[i32] raises NetError`, `read_to_string() -> Future[str] raises NetError`, `shutdown_write() raises NetError`, `peer_addr() -> str raises NetError`.

### Numerical Arrays & Operator Overloading (`std.ndarray`)

`StdRegistry` supports declarative operator overloading (`StdOpSpec`) for `+`, `-`, `*`, `/`, unary `-`, and flat indexing `a[i]` with `BorrowMode::SharedRef` operands (zero implicit clones under `--strict`):

- **`NdArray` (contiguous row-major `f64`):**
  - **Constructors** (both `NdArray.*` static methods and `std.ndarray.*` module functions): `zeros(shape)`, `ones(shape)`, `full(shape, val)`, `arange(start, stop, step)`, `linspace(start, stop, n)`, `eye(n)`, `from_list(xs)`, `from_2d(rows)`.
  - **Operators:** `a + b`, `a - b`, `a * b`, `a / b` (with NumPy right-aligned broadcasting), `a + s`, `a - s`, `a * s`, `a / s`, reverse `s + a`, `s - a`, `s * a`, `s / a` (`s: f64`), `-a`, and flat indexing `a[i] -> f64`.
  - **Shape & indexing:** `shape() -> List[i32]`, `ndim() -> i32`, `len() -> i32`, `is_empty() -> bool`, `reshape(shape)` (supports `-1` inferred dim), `transpose()`, `flatten()`, `at(idx) -> f64`, `at2(r, c) -> f64`, `set(idx, val)`, `set2(r, c, val)`, `slice_1d(start, end)`, `to_list() -> List[f64]`.
  - **Elementwise math & activations:** `exp()`, `ln()`, `sqrt()`, `sin()`, `cos()`, `abs()`, `pow(p)`, `clip(lo, hi)`, `relu()`, `sigmoid()`, `map(f: (f64) -> f64)`.
  - **Reductions:** `sum() -> f64`, `mean() -> f64`, `min() -> f64`, `max() -> f64`, `var() -> f64`, `std() -> f64`, `argmax() -> i32`, `argmin() -> i32`, `sum_axis(axis) -> NdArray`, `mean_axis(axis) -> NdArray`.
  - **Linear algebra:** `dot(other) -> f64`, `matmul(other) -> NdArray` (cache-blocked `i-k-j`), `par_matmul(other) -> NdArray` (`std::thread::scope` row-strip parallel matmul).
- **`IntArray` (contiguous `i32`):**
  - **Constructors:** `IntArray.zeros(shape)`, `IntArray.ones(shape)`, `IntArray.full(shape, val)`, `IntArray.arange(start, stop, step)`, `IntArray.from_list(xs)`.
  - **Operators:** `+`, `-`, `*` with `IntArray` or forward/reverse `i32` scalars, unary `-a`, and flat indexing `a[i] -> i32`.
  - **Methods:** `shape()`, `ndim()`, `len()`, `is_empty()`, `reshape(shape)`, `at(idx) -> i32`, `set(idx, val)`, `sum() -> i64`, `min() -> i32`, `max() -> i32`, `to_ndarray() -> NdArray`, `to_list() -> List[i32]`.

### Columnar DataFrames (`std.dataframe`)

- **`Series`:**
  - **Constructors:** `Series.from_ints(name, vals)`, `Series.from_floats(name, vals)`, `Series.from_strs(name, vals)`, `Series.from_bools(name, vals)`.
  - **Operators:** `+`, `-`, `*`, `/` between `Series` or with forward/reverse `f64` scalars, plus unary `-s`.
  - **Methods:** `name() -> str`, `rename(new_name) -> Series`, `dtype() -> str`, `len() -> i32`, `is_empty() -> bool`, `get_int(idx) -> i32?`, `get_f64(idx) -> f64?`, `get_str(idx) -> str?`, `get_bool(idx) -> bool?`, `to_f64_list() -> List[f64]`, `to_i32_list() -> List[i32]`, `to_str_list() -> List[str]`, `to_ndarray() -> NdArray`, `sum() -> f64`, `mean() -> f64`, `min() -> f64`, `max() -> f64`, `unique_strs() -> List[str]`.
- **`Row`:** `get_int(col)`, `get_f64(col)`, `get_str(col)`, `get_bool(col)`, `int_or(col, default)`, `f64_or(col, default)`, `str_or(col, default)`.
- **`DataFrame`:**
  - **Constructors:** `DataFrame.new()`, `DataFrame.from_series(cols) raises CsvError`, `DataFrame.from_csv(text) raises CsvError`, `DataFrame.read_csv(path) raises IoError`, `DataFrame.from_json(text) raises JsonError`.
  - **Inspection & I/O:** `to_csv()`, `to_json()`, `nrows()`, `ncols()`, `columns()`, `column(name) raises CsvError`, `head(n)`, `tail(n)`, `limit(n)`, `pretty()`, `describe()`.
  - **Transforms, queries & joins:** `with_column(s)`, `select(cols) raises CsvError`, `drop(col)`, `rename(old, new)`, `filter(pred: (Row) -> bool)`, `filter_gt_f64(col, threshold)`, `filter_eq_str(col, value)`, `sort_by(col, ascending)`, `unique(col)`, `group_by(col) -> GroupBy`, `inner_join(other, on_col)`, `left_join(other, on_col)`.
- **`GroupBy`:** `count()`, `sum(val_col)`, `mean(val_col)`, `min(val_col)`, `max(val_col)` (all return `DataFrame`).

### Data Parallelism (`std.parallel`)

Built over `std::thread::scope` and `std::sync::atomic` with adaptive chunking (sequential fast-path for `< 1024` items or 1 thread), deterministic ordering, and `'static` `move` closure capture hoisting:

- `num_threads() -> i32`
- `par_map[T, U](xs: List[T], f: (T) -> U) -> List[U]`
- `par_filter[T](xs: List[T], pred: (T) -> bool) -> List[T]`
- `par_reduce[T](xs: List[T], init: T, combine: (T, T) -> T) -> T`
- `par_map_reduce[T, Acc](xs: List[T], init: Acc, map_fn: (T) -> Acc, combine: (Acc, Acc) -> Acc) -> Acc`
- `par_for_each[T](xs: List[T], f: (T) -> ())`
- `par_sort[T](xs: List[T]) -> List[T]`
- `par_sum_int(xs: List[i32]) -> i64`
- `par_sum_f64(xs: List[f64]) -> f64`
- `par_any[T](xs: List[T], pred: (T) -> bool) -> bool` (short-circuits via `AtomicBool`)
- `par_all[T](xs: List[T], pred: (T) -> bool) -> bool` (short-circuits via `AtomicBool`)
- `par_range_sum(start: i64, end: i64, f: (i64) -> i64) -> i64` (zero-allocation parallel range map-reduce)

### Data Formats (`std.json`, `std.csv`, `std.toml`)

- **`std.json`:** Full RFC 8259 parser/serializer supporting `\uXXXX` + UTF-16 surrogate pairs, scientific notation, and line/column `JsonError` diagnostics.
  - `parse(s) -> JsonValue raises JsonError`, `stringify(v)`, `stringify_pretty(v)`.
  - `JsonValue`: constructors `null()`, `bool(b)`, `int(n)`, `float(f)`, `str(s)`, `array(items)`, `object(entries)`; accessors `is_null()`, `as_bool()`, `as_int()`, `as_f64()`, `as_str()`, `get(key)`, `get_index(idx)`, `len()`, `keys()`, `to_string()`, `to_pretty_string()`.
- **`std.csv`:** RFC 4180 `parse(text) -> List[List[str]] raises CsvError`, `parse_with_header(text) -> List[Dict[str, str]] raises CsvError`, `stringify(rows)`.
- **`std.toml`:** `parse(text) -> TomlValue raises TomlError` supporting tables (`[a]`, `[a.b]`), arrays of tables (`[[a.b]]`), inline tables, comments, and `get`, `get_path`, `as_str`, `as_int`, `as_f64`, `as_bool`, `as_array`, `keys`.

### Text, Randomness, Hashing, Encoding, CLI, Logging & HTTP

- **`std.regex`:** Guaranteed linear-time $O(nm)$ Thompson NFA / Pike VM (`Regex.compile(pattern) raises RegexError`, `is_match`, `find`, `find_all`, `replace_all`, `split`) supporting literals, `.`, `*`/`+`/`?`, `{n}`/`{n,m}`/`{n,}`, `|`, `(...)`, `[...]`/`[^...]`, `^`/`$`, `\d`/`\w`/`\s`/`\D`/`\W`/`\S`, and escapes.
- **`std.rand`:** `Xoshiro256++` `Rng.seeded(seed)` / `Rng.new()` (`next_int`, `range`, `next_f64`, `next_bool`) + `randint`, `random`, `shuffle`, `choice`.
- **`std.hash` & `std.encoding`:** `sha256` (FIPS 180-4), `fnv1a`, `uuid_v4`; `hex_encode`/`hex_decode`, `base64_encode`/`base64_decode`, `url_encode`/`url_decode` (`raises ParseError`).
- **`std.cli` & `std.log`:** `ArgParser.new(name)` (`flag`, `option`, `parse(args) raises ParseError` -> `ParsedArgs` with `has`, `get`, `positional`); `std.log` (`set_level`, `debug`, `info`, `warn`, `error` writing to stderr).
- **`std.http`:** HTTP/1.1 client (`get`, `post`, `post_json`, `request`) and threaded `Server.bind(addr)` (`local_addr`, `get`, `post`, `route` with capturing closures, `serve_one`, `serve_n`, `serve`), plus `Request` and `Response` (`ok`, `json`, `text`, `not_found`, `with_header`, `header`, `is_ok`).
  - Plain HTTP/1.1 only; `https://` URLs raise `HttpError` explaining how to add a TLS-capable crate such as `reqwest` under `[dependencies]` in `bag.toml`.

---

## Multi-File `.bag` Modules

Baguette compiles multi-file projects natively across `bag check`, `bag build`, and `bag run`:

- **Import forms:** `import utils`, `import utils as u`, `import models.user`, `from models.user import User, greet`, and `from ops import *`.
- **Module discovery:** Searches `<entry_dir>/<mod>.bag`, `<entry_dir>/<mod>/mod.bag`, `<project_root>/src/<mod>.bag`, and `<project_root>/src/<mod>/mod.bag`, ignoring `std.*` and `rust.*`.
- **Topological checking & diagnostics:**
  - Circular imports emit `E0203` with the cycle path (e.g. `a -> b -> a`).
  - Missing local modules emit `E0202` listing the searched paths.
  - Cross-module `pub` visibility is enforced (`E0203` on private items).
  - Dependency `.bagi` interfaces (including inferred unannotated `pub def` / `pub async def` signatures, generics/bounds, `pub struct`/`pub enum` methods, and `raises`) are checked statically and emitted as nested `pub mod` Rust modules compiled in a single `rustc` invocation.

```python
# src/models/user.bag
pub struct User:
    pub name: str
    pub score: int

    pub def summary(self) -> str:
        return f"{self.name}: {self.score}"

pub def boost(x: int) -> int:
    return x * 2
```

```python
# src/main.bag
import models.user as mu
from models.user import User

def main():
    let u = User(name="Ada", score=mu.boost(21))
    print(u.summary())  # Ada: 42
```

---

## External Rust Crate Interop (`crates.io`, Path, Git & Tokio)

Import items from Rust's `std` (`import rust.std.cmp as cmp`) directly, or depend on external `crates.io`, local `path`, or `git` crates in `bag.toml`:

```toml
[package]
name = "interop-app"
version = "0.1.0"

[async]
runtime = "builtin"  # or "tokio" to emit #[tokio::main] and inject tokio automatically

[dependencies]
rusqlite = { version = "0.32", features = ["bundled"], shim = "shims/rusqlite.bagi" }
serde_json = "1.0"
serde = { version = "1.0", features = ["derive"], optional = false }
tiny_calc = { path = "../tiny_calc" }
```

```python
import rust.tiny_calc as tc

def main():
    print(tc.triple(14))
```

- **Zero overhead when unused:** When `[dependencies]` is empty and `[async] runtime = "builtin"`, Baguette stays on the fast direct `rustc --extern bag_std=...` path.
- **Cached Cargo bridge:** When `[dependencies]` is non-empty (or `[async] runtime = "tokio"`), `bag-driver` synthesizes a cached Cargo project under `target/bag/cache/cargo_bridge/<project_hash>/` linking `bag-std` and all declared dependencies, mirrors `[profile.release]` + PGO `RUSTFLAGS`, runs `cargo build --message-format=json`, and maps `rustc` errors back to `.bag` source spans via `bag-diagmap`.
- **Optional `.bagi` shims:** Place interface declarations at `shims/<crate>.bagi` or configure `[dependencies.<crate>] shim = "path/to/file.bagi"` to document and validate imported Rust crate APIs (see [`examples/sqlite_app/`](../../examples/sqlite_app/README.md)).
