# Baguette Performance Benchmarks (`bench/`)

This directory tracks Baguette's runtime performance parity against hand-written `rustc -O`
(`opt-level=3`, `lto=fat`, `codegen-units=1`) reference baselines.

## Performance Target

| Component | Target | Measurement Method |
|---|---|---|
| **Runtime (`bag build --release`)** | **≤ 5% overhead vs `rustc -O`** | Median wall-clock time across 5 runs (1 warmup), verified for identical stdout |

## Benchmark Suites (`bench/programs/`)

### Core Suite (`-Suite core`, M1–M4)

| Benchmark | Workload | Notes |
|---|---|---|
| `fib_rec` | Recursive `fib(40)` | Function-call overhead and integer recursion |
| `sieve` | Sieve of Eratosthenes up to `2,000,000` | Tight `Vec`/`List` indexing and branch loops |
| `struct_transform` | 50,000,000 `Vec3` step transforms | Struct value passing and floating-point arithmetic (see caveat below) |
| `vec_sum` | 10,000,000 `i64` list sum | Contiguous allocation and sequential reduction |

> **Caveat on `struct_transform.rs`:** `bench/programs/struct_transform.rs` retains
> `#[inline(never)]` on `fn step(...)` so LLVM cannot fold/eliminate the 50M-iteration loop into
> a constant, whereas `struct_transform.bag` emits a plain `fn step(...)` that `rustc` inlines
> inside the loop. As a result, `struct_transform.bag` measures ~70% faster than the
> `#[inline(never)]` Rust reference baseline while producing identical stdout (`0.000000`).

### M7 Suite (`-Suite m7`, Runtime & Standard Library)

| Benchmark | Workload | Domain Exercised |
|---|---|---|
| `m7_matmul` | 10× dense `256×256` `f64` matrix multiplication | `std.ndarray` (`NdArray.arange`, `reshape`, `transpose`, tiled `i-k-j` `matmul`, `sum`, `*`) |
| `m7_dataframe_etl` | 100,000-row columnar filter + `group_by` `sum`/`mean` | `std.dataframe` (`Series`, `DataFrame.from_series`, `filter_gt_f64`, `group_by`) |
| `m7_async_fanout` | 1,000 concurrent async compute tasks + `join_all` | `std.async` (`async def`, `await`, `spawn_task`, `join_all` multi-threaded executor) |
| `m7_par_map_sum` | 50,000,000-element parallel map-reduce (`(x * x) % 997`) | `std.parallel` (`par_range_sum` over `std::thread::scope`) |

## Running Benchmarks

```powershell
# Run all 8 benchmarks (core + M7) against target\release\bag.exe
.\bench\run_benchmarks.ps1

# Run only core M1-M4 benchmarks or only M7 benchmarks
.\bench\run_benchmarks.ps1 -Suite core
.\bench\run_benchmarks.ps1 -Suite m7

# Customize iterations or Baguette binary path
.\bench\run_benchmarks.ps1 -Suite all -Iterations 7 -Warmup 2 -BagBin .\target\release\bag.exe
```

## Benchmark Rules

1. Always report hardware, `rustc --version`, and exact release flags alongside numbers.
2. Runtime benchmarks must verify identical stdout between the `.bag` and reference `.rs` binaries
   before recording timings.
3. Temporary executables are created in `$env:TEMP\bag_bench_<pid>` and cleaned up automatically
   so the working tree remains clean.
