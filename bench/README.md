# Baguette Performance Benchmarks (`bench/`)

This directory tracks Baguette's runtime performance parity against hand-written `rustc -O`
(`opt-level=3`, `lto=fat`, `codegen-units=1`) reference baselines across Windows and Linux.

## Performance Target

| Component | Target | Measurement Method |
|---|---|---|
| **Runtime (`bag build --release`)** | **≤ 5% overhead vs `rustc -O`** | Median wall-clock time across 5 runs (1 warmup), verified for identical stdout |

## Benchmark Suites (`bench/programs/`)

### Core Suite (`--suite core` / `-Suite core`, M1–M4)

| Benchmark | Workload | Notes |
|---|---|---|
| `fib_rec` | Recursive `fib(40)` | Function-call overhead and integer recursion |
| `sieve` | Sieve of Eratosthenes up to `2,000,000` | Tight `Vec`/`List` indexing and branch loops |
| `struct_transform` | `50,000,000` `Vec3` step transforms | Struct value passing and floating-point arithmetic (see caveat below) |
| `vec_sum` | `10,000,000` `i64` list sum | Contiguous allocation and sequential reduction |

> **Caveat on `struct_transform.rs`:** [`bench/programs/struct_transform.rs`](programs/struct_transform.rs)
> retains `#[inline(never)]` on `fn step(...)` so LLVM cannot fold/eliminate the 50M-iteration loop
> into a constant, whereas [`bench/programs/struct_transform.bag`](programs/struct_transform.bag)
> emits a plain `fn step(...)` that `rustc` inlines inside the loop alongside `-C panic=abort`.
> Both programs execute the exact same 50M steps and produce identical stdout (`0.000000`).

### M7 Suite (`--suite m7` / `-Suite m7`, Runtime & Standard Library)

| Benchmark | Workload | Domain Exercised |
|---|---|---|
| `m7_matmul` | `10×` dense `256×256` `f64` matrix multiplication | `std.ndarray` (`NdArray.arange`, `reshape`, `transpose`, tiled `i-k-j` `matmul`, `sum`, `*`) |
| `m7_dataframe_etl` | `100,000`-row columnar filter + `group_by` `sum`/`mean` | `std.dataframe` (`Series`, `DataFrame.from_series`, `filter_gt_f64`, `group_by`) |
| `m7_async_fanout` | `1,000` concurrent async compute tasks × `25,000` steps + `join_all` | `std.async` (`async def`, `await`, `spawn_task`, `join_all` multi-threaded executor) |
| `m7_par_map_sum` | `150,000,000`-element parallel map-reduce (`0..150_000_000`, `x * x % 997`) | `std.parallel` (`par_range_sum` over `std::thread::scope`) |

## Verified Results (`main` `aa47be1`, `rustc 1.98.1`, 5 iterations, 1 warmup)

| Benchmark | Suite | `rustc -O` Median | Baguette `--release` Median | Overhead | Status | Stdout |
|---|---|---|---|---|---|---|
| `fib_rec` | Core | `284.356 ms` | `279.032 ms` | `-1.87%` | PASS | `102334155` |
| `sieve` | Core | `11.771 ms` | `10.857 ms` | `-7.76%` | PASS | `148933` |
| `struct_transform` | Core | `450.949 ms` | `134.501 ms` | `-70.17%` | PASS | `0.000000` |
| `vec_sum` | Core | `26.356 ms` | `26.391 ms` | `+0.13%` | PASS | `49999995000000` |
| `m7_async_fanout` | M7 | `15.335 ms` | `15.758 ms` | `+2.76%` | PASS | `12449925750` |
| `m7_dataframe_etl` | M7 | `20.636 ms` | `21.34 ms` | `+3.41%` | PASS | `49000 16 16 6080250.00` |
| `m7_matmul` | M7 | `35.344 ms` | `36.272 ms` | `+2.63%` | PASS | `9287446.0549` |
| `m7_par_map_sum` | M7 | `40.344 ms` | `35.128 ms` | `-12.93%` | PASS | `74699996699` |

## Running Benchmarks

### Linux / macOS / Git Bash (`./bench/run_benchmarks.sh`)

```bash
# Run all 8 benchmarks (core + M7), auto-building release bag if needed
./bench/run_benchmarks.sh

# Run only core M1-M4 benchmarks or only M7 benchmarks
./bench/run_benchmarks.sh --suite core
./bench/run_benchmarks.sh --suite m7

# Customize iterations, warmup, parity threshold, or Baguette binary path
./bench/run_benchmarks.sh --suite all --iters 7 --warmup 2 --max-overhead-pct 5.0 --bag-bin ./target/release/bag
```

### Windows PowerShell (`.\bench\run_benchmarks.ps1`)

```powershell
# Run all 8 benchmarks (core + M7) against target\release\bag.exe
.\bench\run_benchmarks.ps1

# Run only core M1-M4 benchmarks or only M7 benchmarks
.\bench\run_benchmarks.ps1 -Suite core
.\bench\run_benchmarks.ps1 -Suite m7

# Customize iterations, warmup, parity threshold, or Baguette binary path
.\bench\run_benchmarks.ps1 -Suite all -Iterations 7 -Warmup 2 -MaxOverheadPct 5.0 -BagBin .\target\release\bag.exe
```

## Benchmark Rules

1. Always report hardware/commit, `rustc --version`, and exact release flags alongside numbers.
2. Runtime benchmarks must verify identical stdout between the `.bag` and reference `.rs` binaries
   before recording timings.
3. Temporary executables are created in `$env:TEMP\bag_bench_<pid>` (PowerShell) or
   `${TMPDIR:-/tmp}/bag_bench_<pid>.XXXXXX` (Bash) and cleaned up automatically so the working tree
   remains clean.
