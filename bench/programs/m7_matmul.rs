const N: usize = 256;
const BLOCK: usize = 64;

fn tiled_matmul(a: &[f64], b: &[f64]) -> Vec<f64> {
    let mut c = vec![0.0_f64; N * N];
    for ii in (0..N).step_by(BLOCK) {
        let i_end = (ii + BLOCK).min(N);
        for kk in (0..N).step_by(BLOCK) {
            let k_end = (kk + BLOCK).min(N);
            for jj in (0..N).step_by(BLOCK) {
                let j_end = (jj + BLOCK).min(N);
                for i in ii..i_end {
                    let c_row = &mut c[i * N..i * N + N];
                    let a_row = &a[i * N..i * N + N];
                    for k in kk..k_end {
                        let a_ik = a_row[k];
                        let b_row = &b[k * N..k * N + N];
                        for j in jj..j_end {
                            c_row[j] += a_ik * b_row[j];
                        }
                    }
                }
            }
        }
    }
    c
}

fn transpose_2d(m: &[f64]) -> Vec<f64> {
    let mut out = vec![0.0_f64; N * N];
    for r in 0..N {
        for c in 0..N {
            out[c * N + r] = m[r * N + c];
        }
    }
    out
}

fn main() {
    let mut a: Vec<f64> = (0..N * N).map(|i| (i as f64) * 0.00001).collect();
    let b_raw: Vec<f64> = (0..N * N).map(|i| (i as f64) * 0.00001).collect();
    let b = transpose_2d(&b_raw);

    let mut total = 0.0_f64;
    for _ in 0..10 {
        let c = tiled_matmul(&a, &b);
        total += c.iter().sum::<f64>();
        a = c.into_iter().map(|v| v * 0.01).collect();
    }
    println!("{total:.4}");
}
