use std::thread;

fn par_range_sum<F>(start: i64, end: i64, f: F) -> i64
where
    F: Fn(i64) -> i64 + Send + Sync,
{
    if end <= start {
        return 0;
    }
    let total_len = (end - start) as usize;
    let threads = thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .min(total_len)
        .max(1);

    if threads == 1 || total_len < 1024 {
        let mut sum = 0_i64;
        for x in start..end {
            sum += f(x);
        }
        return sum;
    }

    let chunk = total_len.div_ceil(threads);
    let f_ref = &f;
    thread::scope(|s| {
        let mut handles = Vec::with_capacity(threads);
        for t in 0..threads {
            let lo = start + (t * chunk) as i64;
            let hi = (lo + chunk as i64).min(end);
            if lo < hi {
                handles.push(s.spawn(move || {
                    let mut local = 0_i64;
                    for x in lo..hi {
                        local += f_ref(x);
                    }
                    local
                }));
            }
        }
        handles.into_iter().map(|h| h.join().unwrap()).sum()
    })
}

fn main() {
    let total = par_range_sum(0, 150_000_000, |x| (x * x) % 997);
    println!("{total}");
}
