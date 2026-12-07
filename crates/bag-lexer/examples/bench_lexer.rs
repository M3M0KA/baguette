//! Release throughput benchmark for `bag-lexer`.
//!
//! Run with:
//! `cargo run --release -p bag-lexer --example bench_lexer`

use std::time::Instant;

use bag_diag::DiagnosticBag;
use bag_lexer::lex;
use bag_span::FileId;
use bag_token::BlockStyle;

fn generate_corpus(style: BlockStyle, target_bytes: usize) -> String {
    let snippet_indent = "\
# Benchmark sample function with arithmetic, strings, and control flow
def compute_score(items_count: int, factor: f64) -> f64:
    total_sum = 0.0
    for idx in 0..items_count:
        if idx % 2 == 0:
            total_sum += (idx as f64) * factor + 3.14159
        else:
            total_sum -= 0.5
    label = \"baguette_fast_lexer_12345\"
    return total_sum

";

    let snippet_braces = "\
// Benchmark sample function with arithmetic, strings, and control flow
def compute_score(items_count: int, factor: f64) -> f64 {
    total_sum = 0.0
    for idx in 0..items_count {
        if idx % 2 == 0 {
            total_sum += (idx as f64) * factor + 3.14159
        } else {
            total_sum -= 0.5
        }
    }
    label = \"baguette_fast_lexer_12345\"
    return total_sum
}

";

    let unit = match style {
        BlockStyle::Indent => snippet_indent,
        BlockStyle::Braces => snippet_braces,
    };

    let mut out = String::with_capacity(target_bytes + unit.len());
    while out.len() < target_bytes {
        out.push_str(unit);
    }
    out
}

fn bench_style(style: BlockStyle, src: &str, iterations: usize) {
    // Warmup
    {
        let mut diags = DiagnosticBag::new();
        let warm = lex(FileId(0), src, &mut diags);
        assert!(!diags.has_errors());
        assert_eq!(warm.style, style);
    }

    let mut best_ns = u128::MAX;
    let mut token_count = 0usize;
    let mut diags = DiagnosticBag::new();

    for _ in 0..iterations {
        let start = Instant::now();
        let out = lex(FileId(0), std::hint::black_box(src), &mut diags);
        let elapsed = start.elapsed().as_nanos();
        token_count = std::hint::black_box(out.tokens.len());
        if elapsed < best_ns {
            best_ns = elapsed;
        }
        assert!(diags.is_empty());
    }

    let bytes = src.len() as f64;
    let secs = (best_ns as f64) / 1e9;
    let gb_per_s = bytes / secs / 1e9;
    let mb_per_s = bytes / secs / 1e6;
    println!(
        "[{style}] {:.2} MB input ({token_count} tokens) -> best {:.2} ms | {:.1} MB/s ({:.3} GB/s)",
        bytes / 1e6,
        (best_ns as f64) / 1e6,
        mb_per_s,
        gb_per_s,
    );
}

fn bench_chunked(style: BlockStyle, chunk: &str, reps: usize, rounds: usize) {
    let mut diags = DiagnosticBag::new();
    let mut best_ns = u128::MAX;
    let mut total_tokens = 0usize;

    for _ in 0..rounds {
        let start = Instant::now();
        let mut toks = 0usize;
        for _ in 0..reps {
            let out = lex(FileId(0), std::hint::black_box(chunk), &mut diags);
            toks += out.tokens.len();
            std::hint::black_box(&out.tokens);
        }
        let elapsed = start.elapsed().as_nanos();
        total_tokens = toks;
        if elapsed < best_ns {
            best_ns = elapsed;
        }
        assert!(diags.is_empty());
    }

    let bytes = (chunk.len() * reps) as f64;
    let secs = (best_ns as f64) / 1e9;
    println!(
        "[{style} chunked {}x{:.1}KB] {:.2} MB total ({total_tokens} tokens) -> best {:.2} ms | {:.1} MB/s ({:.3} GB/s)",
        reps,
        chunk.len() as f64 / 1024.0,
        bytes / 1e6,
        (best_ns as f64) / 1e6,
        bytes / secs / 1e6,
        bytes / secs / 1e9,
    );
}

fn main() {
    let chunk_64k = generate_corpus(BlockStyle::Indent, 64 * 1024);
    let chunk_64k_b = generate_corpus(BlockStyle::Braces, 64 * 1024);
    bench_chunked(BlockStyle::Indent, &chunk_64k, 128, 10);
    bench_chunked(BlockStyle::Braces, &chunk_64k_b, 128, 10);

    let corpus_bytes = 8 * 1024 * 1024;
    let indent_src = generate_corpus(BlockStyle::Indent, corpus_bytes);
    let braces_src = generate_corpus(BlockStyle::Braces, corpus_bytes);

    bench_style(BlockStyle::Indent, &indent_src, 15);
    bench_style(BlockStyle::Braces, &braces_src, 15);
}
