# Baguette Standard Library, Multi-File Modules & Rust Crate Interop

Baguette ships a zero-external-dependency standard library (**23 `std.*` modules** implemented purely on Rust's `std` in [`runtime/bag-std`](../../runtime/bag-std) and registered declaratively in [`crates/bag-std-registry`](../../crates/bag-std-registry)), full multi-file `.bag` module compilation, and seamless `crates.io` / local Rust crate interoperability via `bag.toml`.

---

## Prelude & Standard Error Types (`std.errors`)

Available automatically in every Baguette file without explicit imports:

- **Builtins:** `print`, `println`, `len`, `range`, `Some`, `None`, `Ok`, `Err`
- **Standard Errors (`std.errors`):** `IoError`, `ParseError`, `JsonError`, `NetError`, `RegexError`, `HttpError`, `ProcessError`, `CsvError`, `TomlError`
  - Every error type exposes `message: str`, `ErrType.new(message: str) -> ErrType`, and `.to_string() -> str`.
- **Auto-derived JSON methods:** every user `struct` and `enum` supports `.to_json() -> str` and `Type.from_json(s: str) -> Type raises JsonError`.

---

## `std.*` Module Index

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
  - Dependency `.bagi` interfaces (including inferred unannotated `pub def` signatures, generics/bounds, `pub struct`/`pub enum` methods, and `raises`) are checked statically and emitted as nested `pub mod` Rust modules compiled in a single `rustc` invocation.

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

## External Rust Crate Interop (`crates.io`, Path & Git)

Import items from Rust's `std` (`import rust.std.cmp as cmp`) directly, or depend on external `crates.io`, local `path`, or `git` crates in `bag.toml`:

```toml
[package]
name = "interop-app"
version = "0.1.0"

[dependencies]
serde_json = "1.0"
serde = { version = "1.0", features = ["derive"], optional = false }
tiny_calc = { path = "../tiny_calc" }
```

```python
import rust.tiny_calc as tc

def main():
    print(tc.triple(14))
```

- **Zero overhead when unused:** When `[dependencies]` is empty, Baguette stays on the fast direct `rustc --extern bag_std=...` path.
- **Cached Cargo bridge:** When `[dependencies]` is non-empty, `bag-driver` synthesizes a cached Cargo project under `<cache_dir>/cargo_bridge/<project_hash>/` linking `bag-std` and all declared dependencies, mirrors `[profile.release]` + PGO `RUSTFLAGS`, runs `cargo build --message-format=json`, and maps `rustc` errors back to `.bag` source spans via `bag-diagmap`.
- **Optional `.bagi` shims:** Place interface declarations at `shims/<crate>.bagi` or configure `[dependencies.<crate>] shim = "path/to/file.bagi"` to document and inspect imported Rust crate APIs.
