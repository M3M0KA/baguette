fn count_primes(limit: usize) -> usize {
    let mut is_prime = vec![true; limit];
    if limit > 0 {
        is_prime[0] = false;
    }
    if limit > 1 {
        is_prime[1] = false;
    }

    let mut p = 2;
    while p * p < limit {
        if is_prime[p] {
            let mut m = p * p;
            while m < limit {
                is_prime[m] = false;
                m += p;
            }
        }
        p += 1;
    }

    let mut count = 0usize;
    for i in 2..limit {
        if is_prime[i] {
            count += 1;
        }
    }
    count
}

fn main() {
    println!("{}", count_primes(2_000_000));
}
