# Baguette Performance Benchmarks (`bench/`)

This directory tracks compiler throughput and runtime performance targets across lanes A, B, E,
and G.

## Performance Targets

| Component | Target | Measurement Method | Owner |
|---|---|---|---|
| **Lexer (`bag-lexer`)** | **≥ 1 GB/s** | Byte throughput (`bytes / elapsed`) over synthetic and real `.bag` corpora (both `indent` and `braces` modes, ASCII + UTF-8) | Lane A / G |
| **Parser (`bag-parser`)** | **≥ 2M lines/s** | Lines per second from pre-lexed token slices into `AstArena` | Lane B / G |
| **Runtime (transpiled Rust)** | **≤ 5% overhead vs hand-written Rust** | Wall-clock time compiled with `--release` (`lto = "fat"`, `codegen-units = 1`, `target-cpu=native`) | Lane E / G |

## Planned Directory Layout

```text
bench/
  README.md
  lexer/        # Throughput harnesses + corpus generator (Lane A / G)
  parser/       # Token-stream -> AstArena throughput benchmarks (Lane B / G)
  runtime/      # Paired *.bag and *.rs micro/macro benchmarks (Lane G):
                #   - fib (recursive calls)
                #   - nbody / mandelbrot (f64 loops)
                #   - wordcount (str, HashMap, borrows vs clones)
                #   - tree_sum (recursive Box<Node> traversal)
                #   - parallel_sum (spawn + Arc/Mutex vs channels)
```

## Benchmark Rules

1. Always report hardware, `rustc --version`, and exact release flags alongside numbers.
2. Lexer benchmarks must measure zero-copy tokenization only (exclude disk I/O).
3. Runtime benchmarks must verify identical stdout between the `.bag` and reference `.rs` binaries
   before recording timings.
4. Any implicit clone (`implicit-clone`) or smart pointer (`implicit-pointer`) inserted in a
   runtime benchmark must be audited; `--strict` builds should be benchmarked alongside default
   builds.
