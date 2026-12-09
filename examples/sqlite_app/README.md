# SQLite App Example (`rusqlite` via `crates.io` Interop)

This example demonstrates Baguette's `crates.io` interoperability using `bag.toml` `[dependencies]`
and a typed `.bagi` interface shim (`shims/rusqlite.bagi`).

## Project Layout

```text
examples/sqlite_app/
  bag.toml              # Declares `rusqlite = { version = "0.32", features = ["bundled"], shim = "shims/rusqlite.bagi" }`
  shims/rusqlite.bagi   # Typed `.bagi` interface shim validated by `bag-driver`
  src/main.bag          # Imports `rust.rusqlite as sqlite`, creates an in-memory DB, inserts rows, and queries
```

## How It Works

When `bag run examples/sqlite_app` (or `bag build --release examples/sqlite_app`) runs:

1. `bag-driver` parses `bag.toml` and validates `shims/rusqlite.bagi`.
2. Because `[dependencies]` is non-empty, `bag-driver` automatically synthesizes a cached Cargo
   project under `target/bag/cache/cargo_bridge/<project_hash>/` with `rusqlite` (`bundled` SQLite C
   library) and `bag-std`.
3. `cargo build` fetches and compiles `rusqlite` once, caches the build artifact, and maps any Rust
   diagnostics back to `.bag` source spans via `bag-diagmap`.

## Running

```powershell
# Typecheck and validate manifest + .bagi shim (offline)
bag check examples/sqlite_app

# Build and run the native binary (requires crates.io access on first build to fetch rusqlite)
bag run examples/sqlite_app
```

Expected output:

```text
#1 Ada [kernel] score=98
#4 Barbara [systems] score=97
#2 Grace [compiler] score=95
top_users_total_score=290
```
