use std::collections::HashMap;

fn main() {
    let labels = [
        "g00", "g01", "g02", "g03", "g04", "g05", "g06", "g07",
        "g08", "g09", "g10", "g11", "g12", "g13", "g14", "g15",
    ];
    let n = 100_000usize;
    let mut groups = Vec::with_capacity(n);
    let mut vals = Vec::with_capacity(n);
    let mut scores = Vec::with_capacity(n);

    for i in 0..n {
        groups.push(labels[i % 16].to_owned());
        vals.push(((i * 17 + 3) % 1000) as f64 * 0.25);
        scores.push(((i * 31 + 7) % 100) as f64);
    }

    let mut f_groups = Vec::with_capacity(n / 2);
    let mut f_vals = Vec::with_capacity(n / 2);
    let mut f_scores = Vec::with_capacity(n / 2);
    for i in 0..n {
        if scores[i] > 50.0 {
            f_groups.push(groups[i].clone());
            f_vals.push(vals[i]);
            f_scores.push(scores[i]);
        }
    }

    let mut sum_by_group: HashMap<&str, f64> = HashMap::new();
    for (g, &v) in f_groups.iter().zip(f_vals.iter()) {
        *sum_by_group.entry(g.as_str()).or_insert(0.0) += v;
    }

    let mut mean_by_group: HashMap<&str, (f64, usize)> = HashMap::new();
    for (g, &s) in f_groups.iter().zip(f_scores.iter()) {
        let entry = mean_by_group.entry(g.as_str()).or_insert((0.0, 0));
        entry.0 += s;
        entry.1 += 1;
    }

    let total_val: f64 = f_vals.iter().sum();
    println!(
        "{} {} {} {:.2}",
        f_groups.len(),
        sum_by_group.len(),
        mean_by_group.len(),
        total_val
    );
}
