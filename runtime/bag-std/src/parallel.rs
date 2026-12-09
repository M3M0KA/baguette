//! Lane 4 (`lib-parallel`) runtime implementation: `std.parallel` scoped thread-pool parallelism.
//!
//! Zero external dependencies — built purely on `std::thread::scope` and `std::sync::atomic`.

use std::sync::atomic::{AtomicBool, Ordering};

/// Minimum input length before spawning scoped worker threads.
const PARALLEL_THRESHOLD: usize = 1024;

/// Returns the available hardware parallelism (at least `1`).
pub fn num_threads() -> i32 {
    std::thread::available_parallelism()
        .map(|n| n.get().min(i32::MAX as usize) as i32)
        .unwrap_or(1)
        .max(1)
}

#[inline]
fn worker_count(len: usize) -> usize {
    if len < PARALLEL_THRESHOLD {
        return 1;
    }
    let threads = num_threads() as usize;
    if threads <= 1 {
        1
    } else {
        threads.min(len)
    }
}

/// Executes `f` over `items` in deterministic order, running the first item on the caller
/// thread while spawning scoped worker threads for the remaining items.
fn scope_run_items<I: Send, R: Send>(items: Vec<I>, f: impl Fn(I) -> R + Sync) -> Vec<R> {
    let mut iter = items.into_iter();
    let Some(first) = iter.next() else {
        return Vec::new();
    };
    if iter.len() == 0 {
        return vec![f(first)];
    }
    std::thread::scope(|s| {
        let f_ref = &f;
        let handles: Vec<_> = iter.map(|item| s.spawn(move || f_ref(item))).collect();
        let first_res = f(first);
        let mut out = Vec::with_capacity(handles.len() + 1);
        out.push(first_res);
        for h in handles {
            out.push(
                h.join()
                    .unwrap_or_else(|payload| std::panic::resume_unwind(payload)),
            );
        }
        out
    })
}

fn scope_chunks<T: Sync, R: Send>(
    xs: &[T],
    workers: usize,
    f: impl Fn(&[T]) -> R + Sync,
) -> Vec<R> {
    if xs.is_empty() {
        return Vec::new();
    }
    let chunk_size = xs.len().div_ceil(workers.max(1));
    let chunks: Vec<&[T]> = xs.chunks(chunk_size).collect();
    scope_run_items(chunks, f)
}

fn map_reduce_chunk<T: Clone, Acc>(
    chunk: &[T],
    map_fn: &(impl Fn(T) -> Acc + Sync),
    combine: &(impl Fn(Acc, Acc) -> Acc + Sync),
) -> Option<Acc> {
    let mut iter = chunk.iter();
    let first = iter.next()?;
    let mut acc = map_fn(first.clone());
    for x in iter {
        let mapped = map_fn(x.clone());
        acc = combine(acc, mapped);
    }
    Some(acc)
}

fn tree_reduce<Acc>(
    mut items: Vec<Acc>,
    combine: &(impl Fn(Acc, Acc) -> Acc + Sync),
) -> Option<Acc> {
    if items.is_empty() {
        return None;
    }
    while items.len() > 1 {
        let mut next = Vec::with_capacity(items.len().div_ceil(2));
        let mut iter = items.into_iter();
        while let Some(a) = iter.next() {
            match iter.next() {
                Some(b) => next.push(combine(a, b)),
                None => next.push(a),
            }
        }
        items = next;
    }
    items.into_iter().next()
}

fn merge_sorted<T: Ord>(a: Vec<T>, b: Vec<T>) -> Vec<T> {
    let mut out = Vec::with_capacity(a.len() + b.len());
    let mut ia = a.into_iter();
    let mut ib = b.into_iter();
    let mut na = ia.next();
    let mut nb = ib.next();
    loop {
        match (na, nb) {
            (Some(va), Some(vb)) => {
                if va <= vb {
                    out.push(va);
                    na = ia.next();
                    nb = Some(vb);
                } else {
                    out.push(vb);
                    na = Some(va);
                    nb = ib.next();
                }
            }
            (Some(va), None) => {
                out.push(va);
                out.extend(ia);
                break;
            }
            (None, Some(vb)) => {
                out.push(vb);
                out.extend(ib);
                break;
            }
            (None, None) => break,
        }
    }
    out
}

fn parallel_merge<T: Ord + Send>(mut runs: Vec<Vec<T>>) -> Vec<T> {
    while runs.len() > 1 {
        let mut iter = runs.into_iter();
        let mut pairs = Vec::with_capacity(iter.len() / 2);
        let mut tail = None;
        while let Some(a) = iter.next() {
            if let Some(b) = iter.next() {
                pairs.push((a, b));
            } else {
                tail = Some(a);
            }
        }
        let mut next = scope_run_items(pairs, |(a, b)| merge_sorted(a, b));
        if let Some(t) = tail {
            next.push(t);
        }
        runs = next;
    }
    runs.into_iter().next().unwrap_or_default()
}

fn par_short_circuit<T: Clone + Send + Sync>(
    xs: &[T],
    short_circuit_value: bool,
    pred: impl Fn(T) -> bool + Send + Sync,
) -> bool {
    let workers = worker_count(xs.len());
    if workers <= 1 {
        return if short_circuit_value {
            xs.iter().any(|x| pred(x.clone()))
        } else {
            xs.iter().all(|x| pred(x.clone()))
        };
    }
    let result = AtomicBool::new(!short_circuit_value);
    scope_chunks(xs, workers, |chunk| {
        for x in chunk {
            if result.load(Ordering::Relaxed) == short_circuit_value {
                break;
            }
            if pred(x.clone()) == short_circuit_value {
                result.store(short_circuit_value, Ordering::Relaxed);
                break;
            }
        }
    });
    result.into_inner()
}

/// Applies `f` to every element of `xs` in parallel, preserving element order.
pub fn par_map<T: Clone + Send + Sync, U: Send>(
    xs: &[T],
    f: impl Fn(T) -> U + Send + Sync,
) -> Vec<U> {
    let workers = worker_count(xs.len());
    if workers <= 1 {
        return xs.iter().map(|x| f(x.clone())).collect();
    }
    let chunk_results = scope_chunks(xs, workers, |chunk| {
        let mut out = Vec::with_capacity(chunk.len());
        for x in chunk {
            out.push(f(x.clone()));
        }
        out
    });
    let mut out = Vec::with_capacity(xs.len());
    for chunk in chunk_results {
        out.extend(chunk);
    }
    out
}

/// Keeps elements of `xs` satisfying `pred` in parallel, preserving relative order.
pub fn par_filter<T: Clone + Send + Sync>(
    xs: &[T],
    pred: impl Fn(T) -> bool + Send + Sync,
) -> Vec<T> {
    let workers = worker_count(xs.len());
    if workers <= 1 {
        return xs.iter().filter(|x| pred((*x).clone())).cloned().collect();
    }
    let chunk_results = scope_chunks(xs, workers, |chunk| {
        chunk
            .iter()
            .filter(|x| pred((*x).clone()))
            .cloned()
            .collect::<Vec<T>>()
    });
    let total: usize = chunk_results.iter().map(Vec::len).sum();
    let mut out = Vec::with_capacity(total);
    for chunk in chunk_results {
        out.extend(chunk);
    }
    out
}

/// Reduces `xs` in parallel via tree reduction across chunks starting from `init`.
pub fn par_reduce<T: Clone + Send + Sync>(
    xs: &[T],
    init: T,
    combine: impl Fn(T, T) -> T + Send + Sync,
) -> T {
    par_map_reduce(xs, init, |x| x, combine)
}

/// Maps and reduces `xs` in parallel via tree reduction across chunks starting from `init`.
pub fn par_map_reduce<T: Clone + Send + Sync, Acc: Send>(
    xs: &[T],
    init: Acc,
    map_fn: impl Fn(T) -> Acc + Send + Sync,
    combine: impl Fn(Acc, Acc) -> Acc + Send + Sync,
) -> Acc {
    if xs.is_empty() {
        return init;
    }
    let workers = worker_count(xs.len());
    if workers <= 1 {
        let mut acc = init;
        for x in xs {
            let mapped = map_fn(x.clone());
            acc = combine(acc, mapped);
        }
        return acc;
    }
    let chunk_accs: Vec<Acc> = scope_chunks(xs, workers, |chunk| {
        map_reduce_chunk(chunk, &map_fn, &combine)
    })
    .into_iter()
    .flatten()
    .collect();

    match tree_reduce(chunk_accs, &combine) {
        Some(total) => combine(init, total),
        None => init,
    }
}

/// Executes `f` on every element of `xs` across scoped worker threads.
pub fn par_for_each<T: Clone + Send + Sync>(xs: &[T], f: impl Fn(T) + Send + Sync) {
    let workers = worker_count(xs.len());
    if workers <= 1 {
        for x in xs {
            f(x.clone());
        }
        return;
    }
    scope_chunks(xs, workers, |chunk| {
        for x in chunk {
            f(x.clone());
        }
    });
}

/// Returns a sorted copy of `xs` using parallel chunk `sort_unstable` and balanced parallel merge.
pub fn par_sort<T: Ord + Clone + Send + Sync>(xs: &[T]) -> Vec<T> {
    let workers = worker_count(xs.len());
    if workers <= 1 {
        let mut out = xs.to_vec();
        out.sort_unstable();
        return out;
    }
    let sorted_chunks = scope_chunks(xs, workers, |chunk| {
        let mut v = chunk.to_vec();
        v.sort_unstable();
        v
    });
    parallel_merge(sorted_chunks)
}

/// Sums all `i32` elements of `xs` in parallel, returning `i64` to avoid 32-bit overflow.
pub fn par_sum_int(xs: &[i32]) -> i64 {
    let workers = worker_count(xs.len());
    if workers <= 1 {
        return xs.iter().map(|&x| i64::from(x)).sum();
    }
    scope_chunks(xs, workers, |chunk| {
        chunk.iter().map(|&x| i64::from(x)).sum::<i64>()
    })
    .into_iter()
    .sum()
}

/// Sums all `f64` elements of `xs` in parallel.
pub fn par_sum_f64(xs: &[f64]) -> f64 {
    let workers = worker_count(xs.len());
    if workers <= 1 {
        return xs.iter().copied().sum();
    }
    scope_chunks(xs, workers, |chunk| chunk.iter().copied().sum::<f64>())
        .into_iter()
        .sum()
}

/// Returns `true` if `pred` holds for any element of `xs`, short-circuiting across threads.
pub fn par_any<T: Clone + Send + Sync>(
    xs: &[T],
    pred: impl Fn(T) -> bool + Send + Sync,
) -> bool {
    par_short_circuit(xs, true, pred)
}

/// Returns `true` if `pred` holds for all elements of `xs`, short-circuiting across threads.
pub fn par_all<T: Clone + Send + Sync>(
    xs: &[T],
    pred: impl Fn(T) -> bool + Send + Sync,
) -> bool {
    par_short_circuit(xs, false, pred)
}

/// Zero-allocation parallel map-reduce over the half-open `i64` range `[start, end)`.
#[inline]
pub fn par_range_sum(
    start: i64,
    end: i64,
    f: impl Fn(i64) -> i64 + Send + Sync,
) -> i64 {
    if end <= start {
        return 0;
    }
    let total_len: u128 = (end as i128 - start as i128) as u128;
    let workers = worker_count(usize::try_from(total_len).unwrap_or(usize::MAX));
    if workers <= 1 {
        let mut sum: i64 = 0;
        for i in start..end {
            sum += f(i);
        }
        return sum;
    }
    let workers_u128 = (workers as u128).min(total_len);
    let base = total_len / workers_u128;
    let rem = total_len % workers_u128;
    let f_ref = &f;
    let chunk_bounds = |w: u128| -> (i64, i64) {
        let offset = w * base + w.min(rem);
        let len = base + u128::from(w < rem);
        let s = (start as i128 + offset as i128) as i64;
        let e = (start as i128 + (offset + len) as i128) as i64;
        (s, e)
    };
    std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity((workers_u128 as usize).saturating_sub(1));
        for w in 1..workers_u128 {
            let (s, e) = chunk_bounds(w);
            handles.push(scope.spawn(move || {
                let mut acc: i64 = 0;
                for i in s..e {
                    acc += f_ref(i);
                }
                acc
            }));
        }
        let (s0, e0) = chunk_bounds(0);
        let mut total: i64 = 0;
        for i in s0..e0 {
            total += f_ref(i);
        }
        for h in handles {
            total += h
                .join()
                .unwrap_or_else(|payload| std::panic::resume_unwind(payload));
        }
        total
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicI64;

    #[test]
    fn num_threads_is_positive() {
        assert!(num_threads() >= 1);
    }

    #[test]
    fn par_map_handles_empty_singleton_boundary_and_large() {
        let empty: Vec<i32> = Vec::new();
        assert_eq!(par_map(&empty, |x| x * 2), Vec::<i32>::new());

        assert_eq!(par_map(&[7], |x| x * 3), vec![21]);

        for len in [1023usize, 1024, 1025, 50_000] {
            let input: Vec<i32> = (0..len as i32).collect();
            let offset = 17;
            let got = par_map(&input, |x| (x as i64) * 3 + offset);
            let expected: Vec<i64> = input.iter().map(|&x| (x as i64) * 3 + offset).collect();
            assert_eq!(got, expected, "par_map parity failed for len={len}");
        }

        let words: Vec<String> = (0..2048).map(|i| format!("w{i}")).collect();
        let got_words = par_map(&words, |w| format!("{w}!"));
        let expected_words: Vec<String> = words.iter().map(|w| format!("{w}!")).collect();
        assert_eq!(got_words, expected_words);
    }

    #[test]
    fn par_filter_preserves_order_and_handles_edge_cases() {
        let empty: Vec<i32> = Vec::new();
        assert_eq!(par_filter(&empty, |x| x > 0), Vec::<i32>::new());
        assert_eq!(par_filter(&[5], |x| x == 5), vec![5]);
        assert_eq!(par_filter(&[5], |x| x == 6), Vec::<i32>::new());

        let input: Vec<i32> = (0..50_000).collect();
        assert_eq!(par_filter(&input, |_| false), Vec::<i32>::new());
        assert_eq!(par_filter(&input, |_| true), input);

        let got = par_filter(&input, |x| x % 7 == 0 && x % 3 != 0);
        let expected: Vec<i32> = input
            .iter()
            .copied()
            .filter(|&x| x % 7 == 0 && x % 3 != 0)
            .collect();
        assert_eq!(got, expected);
    }

    #[test]
    fn par_reduce_and_map_reduce_match_sequential() {
        let empty: Vec<i64> = Vec::new();
        assert_eq!(par_reduce(&empty, 42, |a, b| a + b), 42);
        assert_eq!(par_reduce(&[9], 42, |a, b| a + b), 51);

        let input: Vec<i64> = (1..=50_000).collect();
        let seq_sum: i64 = input.iter().sum();
        assert_eq!(par_reduce(&input, 0, |a, b| a + b), seq_sum);
        assert_eq!(par_reduce(&input, 100, |a, b| a + b), seq_sum + 100);

        let strs: Vec<String> = (0..2500).map(|i| format!("{i}")).collect();
        let joined = par_reduce(&strs, String::from("head:"), |a, b| format!("{a}{b}"));
        let expected_joined = format!(
            "head:{}",
            strs.concat()
        );
        assert_eq!(joined, expected_joined);

        assert_eq!(par_map_reduce(&empty, 11i64, |x| x * 2, |a, b| a + b), 11);
        assert_eq!(par_map_reduce(&[5i32], 11i64, |x| i64::from(x) * 2, |a, b| a + b), 21);

        let ints: Vec<i32> = (0..50_000).collect();
        let got_mr = par_map_reduce(&ints, 7i64, |x| i64::from(x) * i64::from(x), |a, b| a + b);
        let seq_mr: i64 = ints
            .iter()
            .map(|&x| i64::from(x) * i64::from(x))
            .fold(7i64, |a, b| a + b);
        assert_eq!(got_mr, seq_mr);
    }

    #[test]
    fn par_for_each_visits_every_element_once() {
        let empty: Vec<i32> = Vec::new();
        let sum = AtomicI64::new(0);
        let count = AtomicI64::new(0);
        par_for_each(&empty, |x| {
            sum.fetch_add(i64::from(x), Ordering::Relaxed);
            count.fetch_add(1, Ordering::Relaxed);
        });
        assert_eq!(sum.load(Ordering::Relaxed), 0);
        assert_eq!(count.load(Ordering::Relaxed), 0);

        par_for_each(&[12], |x| {
            sum.fetch_add(i64::from(x), Ordering::Relaxed);
            count.fetch_add(1, Ordering::Relaxed);
        });
        assert_eq!(sum.load(Ordering::Relaxed), 12);
        assert_eq!(count.load(Ordering::Relaxed), 1);

        sum.store(0, Ordering::Relaxed);
        count.store(0, Ordering::Relaxed);
        let large: Vec<i32> = (1..=50_000).collect();
        par_for_each(&large, |x| {
            sum.fetch_add(i64::from(x), Ordering::Relaxed);
            count.fetch_add(1, Ordering::Relaxed);
        });
        assert_eq!(count.load(Ordering::Relaxed), 50_000);
        assert_eq!(sum.load(Ordering::Relaxed), 50_000i64 * 50_001 / 2);
    }

    #[test]
    fn par_sort_matches_sequential_across_patterns() {
        let empty: Vec<i32> = Vec::new();
        assert_eq!(par_sort(&empty), Vec::<i32>::new());
        assert_eq!(par_sort(&[99]), vec![99]);

        for len in [1023usize, 1024, 1025, 50_000] {
            let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
            let input: Vec<i32> = (0..len)
                .map(|_| {
                    state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                    (state >> 32) as i32
                })
                .collect();
            let got = par_sort(&input);
            let mut expected = input.clone();
            expected.sort();
            assert_eq!(got, expected, "par_sort failed for random len={len}");
        }

        let rev: Vec<i32> = (0..50_000).rev().collect();
        let got_rev = par_sort(&rev);
        let expected_rev: Vec<i32> = (0..50_000).collect();
        assert_eq!(got_rev, expected_rev);

        let dupes = vec![42i32; 5000];
        assert_eq!(par_sort(&dupes), dupes);
    }

    #[test]
    fn par_sum_int_and_f64_handle_edges_and_large_inputs() {
        assert_eq!(par_sum_int(&[]), 0);
        assert_eq!(par_sum_int(&[-5]), -5);
        // Exceeds i32::MAX intentionally to validate i64 return type.
        let big = vec![1_000_000i32; 50_000];
        assert_eq!(par_sum_int(&big), 50_000_000_000i64);

        let seq_ints: Vec<i32> = (1..=50_000).collect();
        assert_eq!(par_sum_int(&seq_ints), 50_000i64 * 50_001 / 2);

        assert_eq!(par_sum_f64(&[]), 0.0);
        assert_eq!(par_sum_f64(&[3.25]), 3.25);
        let exact_floats: Vec<f64> = (0..50_000).map(|i| ((i % 16) as f64) * 0.25).collect();
        let seq_f: f64 = exact_floats.iter().copied().sum();
        assert_eq!(par_sum_f64(&exact_floats), seq_f);
    }

    #[test]
    fn par_any_and_par_all_match_sequential() {
        let empty: Vec<i32> = Vec::new();
        assert!(!par_any(&empty, |_| true));
        assert!(par_all(&empty, |_| false));

        assert!(par_any(&[3], |x| x == 3));
        assert!(!par_any(&[3], |x| x == 4));
        assert!(par_all(&[3], |x| x == 3));
        assert!(!par_all(&[3], |x| x == 4));

        let large: Vec<i32> = (0..50_000).collect();
        assert!(par_any(&large, |x| x == 0));
        assert!(par_any(&large, |x| x == 25_000));
        assert!(par_any(&large, |x| x == 49_999));
        assert!(!par_any(&large, |x| x == 50_000));

        assert!(par_all(&large, |x| (0..50_000).contains(&x)));
        assert!(!par_all(&large, |x| x != 0));
        assert!(!par_all(&large, |x| x != 25_000));
        assert!(!par_all(&large, |x| x != 49_999));
    }

    #[test]
    fn par_range_sum_matches_sequential_including_negative_and_empty() {
        assert_eq!(par_range_sum(10, 10, |i| i), 0);
        assert_eq!(par_range_sum(10, 5, |i| i), 0);
        assert_eq!(par_range_sum(7, 8, |i| i * 10), 70);
        assert_eq!(par_range_sum(-5000, 5000, |i| i), -5000);

        let expected: i64 = (0..50_000i64).map(|i| i * i + 3).sum();
        assert_eq!(par_range_sum(0, 50_000, |i| i * i + 3), expected);
    }
}
