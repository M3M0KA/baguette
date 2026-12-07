fn main() {
    let xs: Vec<i64> = (0..10_000_000i64).collect();
    let mut total: i64 = 0;
    for x in &xs {
        total += *x;
    }
    println!("{total}");
}
