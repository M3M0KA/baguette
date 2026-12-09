//! Lane 2 (`lib-ndarray`) runtime implementation: `std.ndarray` (`NdArray`, `IntArray`, math & matmul).
//!
//! Provides contiguous row-major `NdArray` (`f64`) and `IntArray` (`i32`) with:
//! - NumPy-style right-aligned broadcasting on elementwise arithmetic operators
//! - Scalar arithmetic in both forward and reverse operand orders
//! - Cache-blocked, 4-row register-blocked, LLVM auto-vectorized `matmul`
//! - Multi-threaded row-strip parallel `par_matmul` via `std::thread::scope`
//! - Zero external dependencies (pure `std` Rust)

use std::fmt;

use crate::prelude::BagLen;

// ============================================================================
// Internal Shape, Indexing, and Broadcasting Helpers
// ============================================================================

/// Converts a Baguette `List[int]` shape slice into `Vec<usize>` and computes total element count.
fn parse_shape(shape: &[i32]) -> (Vec<usize>, usize) {
    let mut dims = Vec::with_capacity(shape.len());
    let mut total: usize = 1;
    for &d in shape {
        let u = usize::try_from(d)
            .unwrap_or_else(|_| panic!("ndarray: negative dimension {d} in shape {shape:?}"));
        total = total
            .checked_mul(u)
            .unwrap_or_else(|| panic!("ndarray: shape {shape:?} overflows usize"));
        dims.push(u);
    }
    (dims, total)
}

/// Parses a `reshape` target shape, supporting a single `-1` inferred dimension (NumPy-style).
fn parse_reshape(shape: &[i32], total_len: usize) -> Vec<usize> {
    let mut dims = Vec::with_capacity(shape.len());
    let mut infer_idx: Option<usize> = None;
    let mut known_prod: usize = 1;

    for (idx, &d) in shape.iter().enumerate() {
        if d == -1 {
            assert!(
                infer_idx.is_none(),
                "ndarray: reshape can only specify one unknown (-1) dimension: {shape:?}"
            );
            infer_idx = Some(idx);
            dims.push(0);
        } else {
            let u = usize::try_from(d).unwrap_or_else(|_| {
                panic!("ndarray: invalid negative dimension {d} in reshape {shape:?}")
            });
            known_prod = known_prod
                .checked_mul(u)
                .unwrap_or_else(|| panic!("ndarray: reshape {shape:?} overflows usize"));
            dims.push(u);
        }
    }

    if let Some(idx) = infer_idx {
        assert!(
            known_prod > 0 && total_len % known_prod == 0,
            "ndarray: cannot reshape array of size {total_len} into shape {shape:?}"
        );
        dims[idx] = total_len / known_prod;
    } else {
        assert_eq!(
            known_prod, total_len,
            "ndarray: cannot reshape array of size {total_len} into shape {shape:?}"
        );
    }

    dims
}

/// Converts a Baguette `i32` flat index into a checked `usize` index.
#[inline]
fn checked_flat_index(idx: i32, len: usize) -> usize {
    let i = usize::try_from(idx)
        .unwrap_or_else(|_| panic!("ndarray: index out of bounds: negative index {idx} for len {len}"));
    assert!(
        i < len,
        "ndarray: index out of bounds: index {idx} for len {len}"
    );
    i
}

/// Converts a 2D `(r, c)` index into a checked flat offset.
#[inline]
fn checked_2d_offset(shape: &[usize], r: i32, c: i32) -> usize {
    assert_eq!(
        shape.len(),
        2,
        "ndarray: at2/set2 requires a 2D array, got shape {shape:?}"
    );
    let rows = shape[0];
    let cols = shape[1];
    let ri = usize::try_from(r)
        .unwrap_or_else(|_| panic!("ndarray: row index {r} out of bounds for {rows} rows"));
    let ci = usize::try_from(c)
        .unwrap_or_else(|_| panic!("ndarray: col index {c} out of bounds for {cols} cols"));
    assert!(
        ri < rows,
        "ndarray: row index {r} out of bounds for {rows} rows"
    );
    assert!(
        ci < cols,
        "ndarray: col index {c} out of bounds for {cols} cols"
    );
    ri * cols + ci
}

/// Computes C-contiguous row-major strides for `shape`.
fn contiguous_strides(shape: &[usize]) -> Vec<usize> {
    let mut strides = vec![0usize; shape.len()];
    let mut acc = 1usize;
    for i in (0..shape.len()).rev() {
        strides[i] = acc;
        acc *= shape[i];
    }
    strides
}

/// Computes NumPy right-aligned broadcast shape and aligned broadcast strides for `a` and `b`.
fn broadcast_plan(a_shape: &[usize], b_shape: &[usize]) -> (Vec<usize>, Vec<usize>, Vec<usize>) {
    let out_ndim = a_shape.len().max(b_shape.len());
    let a_raw = contiguous_strides(a_shape);
    let b_raw = contiguous_strides(b_shape);

    let mut out_shape = Vec::with_capacity(out_ndim);
    let mut a_strides = Vec::with_capacity(out_ndim);
    let mut b_strides = Vec::with_capacity(out_ndim);

    for i in 0..out_ndim {
        let (da, sa) = if i + a_shape.len() >= out_ndim {
            let ai = i + a_shape.len() - out_ndim;
            (a_shape[ai], a_raw[ai])
        } else {
            (1, 0)
        };
        let (db, sb) = if i + b_shape.len() >= out_ndim {
            let bi = i + b_shape.len() - out_ndim;
            (b_shape[bi], b_raw[bi])
        } else {
            (1, 0)
        };

        let out_d = if da == db {
            da
        } else if da == 1 {
            db
        } else if db == 1 {
            da
        } else {
            panic!("ndarray: cannot broadcast shapes {a_shape:?} and {b_shape:?}");
        };

        out_shape.push(out_d);
        a_strides.push(if da == 1 { 0 } else { sa });
        b_strides.push(if db == 1 { 0 } else { sb });
    }

    (out_shape, a_strides, b_strides)
}

/// Applies an elementwise binary operation `op` across two contiguous arrays with NumPy broadcasting.
///
/// Specializes same-shape, scalar-operand, and contiguous-inner-axis layouts so LLVM emits
/// auto-vectorized loops with zero per-element division or modulo.
#[inline]
fn broadcast_binary<T: Copy>(
    a_data: &[T],
    a_shape: &[usize],
    b_data: &[T],
    b_shape: &[usize],
    op: impl Fn(T, T) -> T,
) -> (Vec<T>, Vec<usize>) {
    // Fast path 1: identical shapes -> straight linear zip loop (auto-vectorizable).
    if a_shape == b_shape {
        let len = a_data.len();
        debug_assert_eq!(len, b_data.len());
        let mut out = Vec::with_capacity(len);
        for (&x, &y) in a_data.iter().zip(b_data.iter()) {
            out.push(op(x, y));
        }
        return (out, a_shape.to_vec());
    }

    let (out_shape, a_strides, b_strides) = broadcast_plan(a_shape, b_shape);
    let out_len: usize = out_shape.iter().product();
    if out_len == 0 {
        return (Vec::new(), out_shape);
    }

    // Fast path 2: single-element operand broadcast.
    if b_data.len() == 1 && a_data.len() == out_len {
        let s = b_data[0];
        let mut out = Vec::with_capacity(out_len);
        for &x in a_data {
            out.push(op(x, s));
        }
        return (out, out_shape);
    }
    if a_data.len() == 1 && b_data.len() == out_len {
        let s = a_data[0];
        let mut out = Vec::with_capacity(out_len);
        for &y in b_data {
            out.push(op(s, y));
        }
        return (out, out_shape);
    }

    // General N-D broadcast with tight inner loop over the last dimension.
    let out_ndim = out_shape.len();
    if out_ndim == 0 {
        return (vec![op(a_data[0], b_data[0])], out_shape);
    }

    let last_dim = out_shape[out_ndim - 1];
    let outer_count = out_len / last_dim;
    let a_last_stride = a_strides[out_ndim - 1];
    let b_last_stride = b_strides[out_ndim - 1];

    let mut out = Vec::with_capacity(out_len);
    let outer_ndim = out_ndim - 1;
    let mut coords = vec![0usize; outer_ndim];
    let mut a_base = 0usize;
    let mut b_base = 0usize;

    for _ in 0..outer_count {
        match (a_last_stride, b_last_stride) {
            (1, 1) => {
                let a_slice = &a_data[a_base..a_base + last_dim];
                let b_slice = &b_data[b_base..b_base + last_dim];
                for (&x, &y) in a_slice.iter().zip(b_slice.iter()) {
                    out.push(op(x, y));
                }
            }
            (1, 0) => {
                let a_slice = &a_data[a_base..a_base + last_dim];
                let bv = b_data[b_base];
                for &x in a_slice {
                    out.push(op(x, bv));
                }
            }
            (0, 1) => {
                let av = a_data[a_base];
                let b_slice = &b_data[b_base..b_base + last_dim];
                for &y in b_slice {
                    out.push(op(av, y));
                }
            }
            _ => {
                for j in 0..last_dim {
                    out.push(op(
                        a_data[a_base + j * a_last_stride],
                        b_data[b_base + j * b_last_stride],
                    ));
                }
            }
        }

        // Advance multi-dimensional odometer across outer dimensions.
        for d in (0..outer_ndim).rev() {
            coords[d] += 1;
            a_base += a_strides[d];
            b_base += b_strides[d];
            if coords[d] < out_shape[d] {
                break;
            }
            a_base -= coords[d] * a_strides[d];
            b_base -= coords[d] * b_strides[d];
            coords[d] = 0;
        }
    }

    (out, out_shape)
}

// ============================================================================
// High-Speed Cache-Blocked Tiled Matmul Kernel
// ============================================================================

/// Cache-blocked, 4-row register-blocked `i-k-j` matrix multiply kernel: `C += A * B`.
///
/// Computes `c[m x n] += a[m x k] * b[k x n]` over contiguous row-major slices with
/// zero bounds checks inside the innermost `j` vector loop so LLVM emits AVX2/FMA
/// instructions cleanly.
fn matmul_blocked_kernel(a: &[f64], b: &[f64], c: &mut [f64], m: usize, k: usize, n: usize) {
    assert_eq!(a.len(), m * k);
    assert_eq!(b.len(), k * n);
    assert_eq!(c.len(), m * n);

    if m == 0 || k == 0 || n == 0 {
        return;
    }

    const BM: usize = 64;
    const BK: usize = 64;
    const BN: usize = 64;

    for i0 in (0..m).step_by(BM) {
        let i_end = (i0 + BM).min(m);
        for k0 in (0..k).step_by(BK) {
            let k_end = (k0 + BK).min(k);
            let k_len = k_end - k0;

            for j0 in (0..n).step_by(BN) {
                let j_end = (j0 + BN).min(n);
                let j_len = j_end - j0;

                // 4-row register-blocked micro-kernel: reuses each `b_row` element across 4 rows of C.
                let mut i = i0;
                while i + 4 <= i_end {
                    let (r0, rest) = c[i * n..(i + 4) * n].split_at_mut(n);
                    let (r1, rest) = rest.split_at_mut(n);
                    let (r2, r3) = rest.split_at_mut(n);

                    let c0 = &mut r0[j0..j_end];
                    let c1 = &mut r1[j0..j_end];
                    let c2 = &mut r2[j0..j_end];
                    let c3 = &mut r3[j0..j_end];

                    let a0_row = &a[i * k + k0..i * k + k_end];
                    let a1_row = &a[(i + 1) * k + k0..(i + 1) * k + k_end];
                    let a2_row = &a[(i + 2) * k + k0..(i + 2) * k + k_end];
                    let a3_row = &a[(i + 3) * k + k0..(i + 3) * k + k_end];

                    for kk in 0..k_len {
                        let a0 = a0_row[kk];
                        let a1 = a1_row[kk];
                        let a2 = a2_row[kk];
                        let a3 = a3_row[kk];
                        let b_row = &b[(k0 + kk) * n + j0..(k0 + kk) * n + j_end];

                        // Assert identical slice lengths once outside `j` so LLVM eliminates
                        // all bounds checks in the inner vectorized FMA loop.
                        if j_len == BN {
                            let b_s: &[f64; BN] = b_row[..BN].try_into().unwrap();
                            let c0_s: &mut [f64; BN] = (&mut c0[..BN]).try_into().unwrap();
                            let c1_s: &mut [f64; BN] = (&mut c1[..BN]).try_into().unwrap();
                            let c2_s: &mut [f64; BN] = (&mut c2[..BN]).try_into().unwrap();
                            let c3_s: &mut [f64; BN] = (&mut c3[..BN]).try_into().unwrap();
                            for j in 0..BN {
                                let bv = b_s[j];
                                c0_s[j] += a0 * bv;
                                c1_s[j] += a1 * bv;
                                c2_s[j] += a2 * bv;
                                c3_s[j] += a3 * bv;
                            }
                        } else {
                            let b_s = &b_row[..j_len];
                            let c0_s = &mut c0[..j_len];
                            let c1_s = &mut c1[..j_len];
                            let c2_s = &mut c2[..j_len];
                            let c3_s = &mut c3[..j_len];
                            for j in 0..j_len {
                                let bv = b_s[j];
                                c0_s[j] += a0 * bv;
                                c1_s[j] += a1 * bv;
                                c2_s[j] += a2 * bv;
                                c3_s[j] += a3 * bv;
                            }
                        }
                    }

                    i += 4;
                }

                // Remaining 0..3 rows in this tile.
                while i < i_end {
                    let c_row = &mut c[i * n + j0..i * n + j_end];
                    let a_row = &a[i * k + k0..i * k + k_end];
                    for kk in 0..k_len {
                        let a_ik = a_row[kk];
                        let b_row = &b[(k0 + kk) * n + j0..(k0 + kk) * n + j_end];
                        let b_s = &b_row[..j_len];
                        let c_s = &mut c_row[..j_len];
                        for j in 0..j_len {
                            c_s[j] += a_ik * b_s[j];
                        }
                    }
                    i += 1;
                }
            }
        }
    }
}

// ============================================================================
// NdArray (f64)
// ============================================================================

/// High-speed contiguous row-major N-dimensional `f64` array (`std.ndarray.NdArray`).
#[derive(Clone, Debug, PartialEq)]
pub struct NdArray {
    data: Vec<f64>,
    shape: Vec<usize>,
}

impl NdArray {
    /// Constructs an `NdArray` directly from owned `data` and `shape` (for zero-copy Rust interop).
    #[inline]
    pub fn from_vec_shape(data: Vec<f64>, shape: Vec<usize>) -> Self {
        let expected: usize = shape.iter().product();
        assert_eq!(
            data.len(),
            expected,
            "ndarray: data len {} does not match shape {shape:?} (expected {expected})",
            data.len()
        );
        Self { data, shape }
    }

    /// Returns a read-only slice of the underlying contiguous `f64` storage.
    #[inline]
    pub fn data(&self) -> &[f64] {
        &self.data
    }

    /// Returns the shape dimensions as a `usize` slice.
    #[inline]
    pub fn shape_slice(&self) -> &[usize] {
        &self.shape
    }

    /// Consumes the array and returns the underlying contiguous `Vec<f64>`.
    #[inline]
    pub fn into_vec(self) -> Vec<f64> {
        self.data
    }

    // ---- Constructors ----

    /// Creates an array filled with `0.0` of the given `shape`.
    #[inline]
    pub fn zeros(shape: &[i32]) -> Self {
        let (dims, total) = parse_shape(shape);
        Self {
            data: vec![0.0; total],
            shape: dims,
        }
    }

    /// Creates an array filled with `1.0` of the given `shape`.
    #[inline]
    pub fn ones(shape: &[i32]) -> Self {
        let (dims, total) = parse_shape(shape);
        Self {
            data: vec![1.0; total],
            shape: dims,
        }
    }

    /// Creates an array filled with `val` of the given `shape`.
    #[inline]
    pub fn full(shape: &[i32], val: f64) -> Self {
        let (dims, total) = parse_shape(shape);
        Self {
            data: vec![val; total],
            shape: dims,
        }
    }

    /// Creates a 1D array with evenly spaced values within `[start, stop)` separated by `step`.
    pub fn arange(start: f64, stop: f64, step: f64) -> Self {
        assert!(
            step != 0.0 && step.is_finite(),
            "ndarray: arange step must be finite and non-zero, got {step}"
        );
        if (step > 0.0 && start >= stop) || (step < 0.0 && start <= stop) {
            return Self {
                data: Vec::new(),
                shape: vec![0],
            };
        }
        let est = ((stop - start) / step).ceil().max(0.0) as usize;
        let mut data = Vec::with_capacity(est);
        let mut i = 0usize;
        loop {
            let val = start + (i as f64) * step;
            if (step > 0.0 && val >= stop) || (step < 0.0 && val <= stop) {
                break;
            }
            data.push(val);
            i += 1;
        }
        let len = data.len();
        Self {
            data,
            shape: vec![len],
        }
    }

    /// Creates a 1D array of `n` evenly spaced values over the closed interval `[start, stop]`.
    pub fn linspace(start: f64, stop: f64, n: i32) -> Self {
        let count = usize::try_from(n)
            .unwrap_or_else(|_| panic!("ndarray: linspace count must be non-negative, got {n}"));
        if count == 0 {
            return Self {
                data: Vec::new(),
                shape: vec![0],
            };
        }
        if count == 1 {
            return Self {
                data: vec![start],
                shape: vec![1],
            };
        }
        let mut data = Vec::with_capacity(count);
        let denom = (count - 1) as f64;
        let span = stop - start;
        for i in 0..count {
            if i == count - 1 {
                data.push(stop);
            } else {
                data.push(start + span * (i as f64) / denom);
            }
        }
        Self {
            data,
            shape: vec![count],
        }
    }

    /// Creates an `n x n` 2D identity matrix.
    pub fn eye(n: i32) -> Self {
        let size = usize::try_from(n)
            .unwrap_or_else(|_| panic!("ndarray: eye size must be non-negative, got {n}"));
        let mut data = vec![0.0; size * size];
        for i in 0..size {
            data[i * size + i] = 1.0;
        }
        Self {
            data,
            shape: vec![size, size],
        }
    }

    /// Creates a 1D `NdArray` from a slice of `f64` values.
    #[inline]
    pub fn from_list(xs: &[f64]) -> Self {
        Self {
            data: xs.to_vec(),
            shape: vec![xs.len()],
        }
    }

    /// Creates a 2D `NdArray` from a list of equal-length `f64` rows.
    pub fn from_2d(rows: &[Vec<f64>]) -> Self {
        if rows.is_empty() {
            return Self {
                data: Vec::new(),
                shape: vec![0, 0],
            };
        }
        let num_rows = rows.len();
        let num_cols = rows[0].len();
        let mut data = Vec::with_capacity(num_rows * num_cols);
        for (r, row) in rows.iter().enumerate() {
            assert_eq!(
                row.len(),
                num_cols,
                "ndarray: from_2d ragged row {r} has length {}, expected {num_cols}",
                row.len()
            );
            data.extend_from_slice(row);
        }
        Self {
            data,
            shape: vec![num_rows, num_cols],
        }
    }

    // ---- Shape & Indexing ----

    /// Returns the dimensions of the array as `List[int]`.
    #[inline]
    pub fn shape(&self) -> Vec<i32> {
        self.shape.iter().map(|&d| d as i32).collect()
    }

    /// Returns the number of dimensions (rank) of the array.
    #[inline]
    pub fn ndim(&self) -> i32 {
        self.shape.len() as i32
    }

    /// Returns the total number of elements in the array.
    #[inline]
    pub fn len(&self) -> i32 {
        self.data.len() as i32
    }

    /// Returns `true` if the array contains zero elements.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// Returns a new `NdArray` with the same elements rearranged to `shape`.
    #[inline]
    pub fn reshape(&self, shape: &[i32]) -> Self {
        let new_shape = parse_reshape(shape, self.data.len());
        Self {
            data: self.data.clone(),
            shape: new_shape,
        }
    }

    /// Returns the transposed array (reverses axes; fast cache-tiled path for 2D).
    pub fn transpose(&self) -> Self {
        let ndim = self.shape.len();
        if ndim <= 1 {
            return self.clone();
        }
        if ndim == 2 {
            let rows = self.shape[0];
            let cols = self.shape[1];
            let mut out = vec![0.0; rows * cols];
            const BLOCK: usize = 32;
            for r0 in (0..rows).step_by(BLOCK) {
                let r_end = (r0 + BLOCK).min(rows);
                for c0 in (0..cols).step_by(BLOCK) {
                    let c_end = (c0 + BLOCK).min(cols);
                    for r in r0..r_end {
                        let src_row = &self.data[r * cols..r * cols + cols];
                        for c in c0..c_end {
                            out[c * rows + r] = src_row[c];
                        }
                    }
                }
            }
            return Self {
                data: out,
                shape: vec![cols, rows],
            };
        }

        // General N-D axis reversal.
        let mut new_shape = self.shape.clone();
        new_shape.reverse();
        let src_strides = contiguous_strides(&self.shape);
        let mut rev_src_strides = src_strides;
        rev_src_strides.reverse();

        let total = self.data.len();
        let mut out = Vec::with_capacity(total);
        if total == 0 {
            return Self {
                data: out,
                shape: new_shape,
            };
        }

        let mut coords = vec![0usize; ndim];
        let mut src_offset = 0usize;
        for _ in 0..total {
            out.push(self.data[src_offset]);
            for d in (0..ndim).rev() {
                coords[d] += 1;
                src_offset += rev_src_strides[d];
                if coords[d] < new_shape[d] {
                    break;
                }
                src_offset -= coords[d] * rev_src_strides[d];
                coords[d] = 0;
            }
        }
        Self {
            data: out,
            shape: new_shape,
        }
    }

    /// Returns a 1D copy of the array's elements in row-major order.
    #[inline]
    pub fn flatten(&self) -> Self {
        Self {
            data: self.data.clone(),
            shape: vec![self.data.len()],
        }
    }

    /// Returns the element at flat index `idx`.
    #[inline]
    pub fn at(&self, idx: i32) -> f64 {
        let i = checked_flat_index(idx, self.data.len());
        self.data[i]
    }

    /// Returns the element at 2D coordinate `(r, c)`.
    #[inline]
    pub fn at2(&self, r: i32, c: i32) -> f64 {
        let off = checked_2d_offset(&self.shape, r, c);
        self.data[off]
    }

    /// Sets the element at flat index `idx` to `val`.
    #[inline]
    pub fn set(&mut self, idx: i32, val: f64) {
        let i = checked_flat_index(idx, self.data.len());
        self.data[i] = val;
    }

    /// Sets the element at 2D coordinate `(r, c)` to `val`.
    #[inline]
    pub fn set2(&mut self, r: i32, c: i32, val: f64) {
        let off = checked_2d_offset(&self.shape, r, c);
        self.data[off] = val;
    }

    /// Returns a contiguous 1D slice `[start, end)` clamped to `[0, len]`.
    pub fn slice_1d(&self, start: i32, end: i32) -> Self {
        let len = self.data.len();
        let s = if start <= 0 {
            0
        } else {
            (start as usize).min(len)
        };
        let e = if end <= 0 { 0 } else { (end as usize).min(len) };
        if s >= e {
            return Self {
                data: Vec::new(),
                shape: vec![0],
            };
        }
        let slice = self.data[s..e].to_vec();
        let slice_len = slice.len();
        Self {
            data: slice,
            shape: vec![slice_len],
        }
    }

    /// Copies the elements into a flat `Vec<f64>` (`List[f64]`).
    #[inline]
    pub fn to_list(&self) -> Vec<f64> {
        self.data.clone()
    }

    // ---- Elementwise Math & ML Activations ----

    /// Elementwise natural exponential `e^x`.
    #[inline]
    pub fn exp(&self) -> Self {
        Self {
            data: self.data.iter().map(|&x| x.exp()).collect(),
            shape: self.shape.clone(),
        }
    }

    /// Elementwise natural logarithm `ln(x)`.
    #[inline]
    pub fn ln(&self) -> Self {
        Self {
            data: self.data.iter().map(|&x| x.ln()).collect(),
            shape: self.shape.clone(),
        }
    }

    /// Elementwise square root `sqrt(x)`.
    #[inline]
    pub fn sqrt(&self) -> Self {
        Self {
            data: self.data.iter().map(|&x| x.sqrt()).collect(),
            shape: self.shape.clone(),
        }
    }

    /// Elementwise sine `sin(x)`.
    #[inline]
    pub fn sin(&self) -> Self {
        Self {
            data: self.data.iter().map(|&x| x.sin()).collect(),
            shape: self.shape.clone(),
        }
    }

    /// Elementwise cosine `cos(x)`.
    #[inline]
    pub fn cos(&self) -> Self {
        Self {
            data: self.data.iter().map(|&x| x.cos()).collect(),
            shape: self.shape.clone(),
        }
    }

    /// Elementwise absolute value `|x|`.
    #[inline]
    pub fn abs(&self) -> Self {
        Self {
            data: self.data.iter().map(|&x| x.abs()).collect(),
            shape: self.shape.clone(),
        }
    }

    /// Elementwise power `x^p`.
    #[inline]
    pub fn pow(&self, p: f64) -> Self {
        Self {
            data: self.data.iter().map(|&x| x.powf(p)).collect(),
            shape: self.shape.clone(),
        }
    }

    /// Clamps every element into `[lo, hi]`.
    #[inline]
    pub fn clip(&self, lo: f64, hi: f64) -> Self {
        Self {
            data: self.data.iter().map(|&x| x.max(lo).min(hi)).collect(),
            shape: self.shape.clone(),
        }
    }

    /// Elementwise Rectified Linear Unit `max(0.0, x)`.
    #[inline]
    pub fn relu(&self) -> Self {
        Self {
            data: self.data.iter().map(|&x| x.max(0.0)).collect(),
            shape: self.shape.clone(),
        }
    }

    /// Elementwise logistic sigmoid `1.0 / (1.0 + exp(-x))`.
    #[inline]
    pub fn sigmoid(&self) -> Self {
        Self {
            data: self
                .data
                .iter()
                .map(|&x| 1.0 / (1.0 + (-x).exp()))
                .collect(),
            shape: self.shape.clone(),
        }
    }

    /// Applies closure `f` to every element, preserving shape.
    #[inline]
    pub fn map(&self, mut f: impl FnMut(f64) -> f64) -> Self {
        Self {
            data: self.data.iter().map(|&x| f(x)).collect(),
            shape: self.shape.clone(),
        }
    }

    // ---- Reductions ----

    /// Sums all elements (4-way unrolled for SIMD throughput).
    #[inline]
    pub fn sum(&self) -> f64 {
        let mut acc = [0.0f64; 4];
        let chunks = self.data.chunks_exact(4);
        let rem = chunks.remainder();
        for c in chunks {
            acc[0] += c[0];
            acc[1] += c[1];
            acc[2] += c[2];
            acc[3] += c[3];
        }
        let mut total = (acc[0] + acc[1]) + (acc[2] + acc[3]);
        for &x in rem {
            total += x;
        }
        total
    }

    /// Returns the arithmetic mean of all elements.
    #[inline]
    pub fn mean(&self) -> f64 {
        assert!(
            !self.data.is_empty(),
            "ndarray: mean() called on empty array"
        );
        self.sum() / (self.data.len() as f64)
    }

    /// Returns the minimum element.
    #[inline]
    pub fn min(&self) -> f64 {
        assert!(!self.data.is_empty(), "ndarray: min() called on empty array");
        let mut best = self.data[0];
        for &x in &self.data[1..] {
            if x < best {
                best = x;
            }
        }
        best
    }

    /// Returns the maximum element.
    #[inline]
    pub fn max(&self) -> f64 {
        assert!(!self.data.is_empty(), "ndarray: max() called on empty array");
        let mut best = self.data[0];
        for &x in &self.data[1..] {
            if x > best {
                best = x;
            }
        }
        best
    }

    /// Returns the population variance `sum((x - mean)^2) / n`.
    #[inline]
    pub fn var(&self) -> f64 {
        let m = self.mean();
        let mut acc = [0.0f64; 4];
        let chunks = self.data.chunks_exact(4);
        let rem = chunks.remainder();
        for c in chunks {
            let d0 = c[0] - m;
            let d1 = c[1] - m;
            let d2 = c[2] - m;
            let d3 = c[3] - m;
            acc[0] += d0 * d0;
            acc[1] += d1 * d1;
            acc[2] += d2 * d2;
            acc[3] += d3 * d3;
        }
        let mut sum_sq = (acc[0] + acc[1]) + (acc[2] + acc[3]);
        for &x in rem {
            let d = x - m;
            sum_sq += d * d;
        }
        sum_sq / (self.data.len() as f64)
    }

    /// Returns the population standard deviation `sqrt(var())`.
    #[inline]
    pub fn std(&self) -> f64 {
        self.var().sqrt()
    }

    /// Returns the flat index of the first maximum element.
    #[inline]
    pub fn argmax(&self) -> i32 {
        assert!(
            !self.data.is_empty(),
            "ndarray: argmax() called on empty array"
        );
        let mut best_idx = 0usize;
        let mut best_val = self.data[0];
        for (i, &x) in self.data.iter().enumerate().skip(1) {
            if x > best_val {
                best_val = x;
                best_idx = i;
            }
        }
        best_idx as i32
    }

    /// Returns the flat index of the first minimum element.
    #[inline]
    pub fn argmin(&self) -> i32 {
        assert!(
            !self.data.is_empty(),
            "ndarray: argmin() called on empty array"
        );
        let mut best_idx = 0usize;
        let mut best_val = self.data[0];
        for (i, &x) in self.data.iter().enumerate().skip(1) {
            if x < best_val {
                best_val = x;
                best_idx = i;
            }
        }
        best_idx as i32
    }

    /// Sums elements along the given `axis`, removing that axis from the result shape.
    pub fn sum_axis(&self, axis: i32) -> Self {
        let ndim = self.shape.len();
        let ax = usize::try_from(axis)
            .unwrap_or_else(|_| panic!("ndarray: negative axis {axis} for ndim {ndim}"));
        assert!(
            ax < ndim,
            "ndarray: axis {axis} out of bounds for array of ndim {ndim}"
        );

        let outer: usize = self.shape[..ax].iter().product();
        let axis_len = self.shape[ax];
        let inner: usize = self.shape[ax + 1..].iter().product();

        let out_shape = if ndim == 1 {
            vec![1]
        } else {
            let mut s = Vec::with_capacity(ndim - 1);
            s.extend_from_slice(&self.shape[..ax]);
            s.extend_from_slice(&self.shape[ax + 1..]);
            s
        };

        let mut out = vec![0.0; outer * inner];
        if inner == 1 {
            for (o, dst) in out.iter_mut().enumerate() {
                let row = &self.data[o * axis_len..(o + 1) * axis_len];
                let mut acc = 0.0;
                for &v in row {
                    acc += v;
                }
                *dst = acc;
            }
        } else {
            for o in 0..outer {
                let dst = &mut out[o * inner..(o + 1) * inner];
                for k in 0..axis_len {
                    let src_start = (o * axis_len + k) * inner;
                    let src = &self.data[src_start..src_start + inner];
                    for (d, &s) in dst.iter_mut().zip(src.iter()) {
                        *d += s;
                    }
                }
            }
        }

        Self {
            data: out,
            shape: out_shape,
        }
    }

    /// Computes the arithmetic mean along the given `axis`.
    pub fn mean_axis(&self, axis: i32) -> Self {
        let ndim = self.shape.len();
        let ax = usize::try_from(axis)
            .unwrap_or_else(|_| panic!("ndarray: negative axis {axis} for ndim {ndim}"));
        assert!(
            ax < ndim,
            "ndarray: axis {axis} out of bounds for array of ndim {ndim}"
        );
        let axis_len = self.shape[ax];
        assert!(
            axis_len > 0,
            "ndarray: mean_axis({axis}) called on zero-length axis"
        );
        let mut summed = self.sum_axis(axis);
        let inv = 1.0 / (axis_len as f64);
        for v in &mut summed.data {
            *v *= inv;
        }
        summed
    }

    // ---- High-Speed Linear Algebra ----

    /// Computes the 1D dot product of two equal-length 1D `NdArray`s.
    #[inline]
    pub fn dot(&self, other: &NdArray) -> f64 {
        assert!(
            self.shape.len() == 1 && other.shape.len() == 1,
            "ndarray: dot requires two 1D arrays, got shapes {:?} and {:?}",
            self.shape,
            other.shape
        );
        assert_eq!(
            self.data.len(),
            other.data.len(),
            "ndarray: dot length mismatch: {} vs {}",
            self.data.len(),
            other.data.len()
        );

        let mut acc = [0.0f64; 4];
        let a_chunks = self.data.chunks_exact(4);
        let b_chunks = other.data.chunks_exact(4);
        let a_rem = a_chunks.remainder();
        let b_rem = b_chunks.remainder();
        for (ac, bc) in a_chunks.zip(b_chunks) {
            acc[0] += ac[0] * bc[0];
            acc[1] += ac[1] * bc[1];
            acc[2] += ac[2] * bc[2];
            acc[3] += ac[3] * bc[3];
        }
        let mut sum = (acc[0] + acc[1]) + (acc[2] + acc[3]);
        for (&x, &y) in a_rem.iter().zip(b_rem.iter()) {
            sum += x * y;
        }
        sum
    }

    /// 2D matrix multiplication `(M, K) x (K, N) -> (M, N)` using a cache-blocked tiled `i-k-j` kernel.
    pub fn matmul(&self, other: &NdArray) -> Self {
        assert!(
            self.shape.len() == 2 && other.shape.len() == 2,
            "ndarray: matmul requires two 2D arrays, got shapes {:?} and {:?}",
            self.shape,
            other.shape
        );
        let m = self.shape[0];
        let k = self.shape[1];
        let k2 = other.shape[0];
        let n = other.shape[1];
        assert_eq!(
            k, k2,
            "ndarray: matmul inner dimension mismatch: ({m}, {k}) x ({k2}, {n})"
        );

        let mut c = vec![0.0; m * n];
        matmul_blocked_kernel(&self.data, &other.data, &mut c, m, k, n);
        Self {
            data: c,
            shape: vec![m, n],
        }
    }

    /// Multi-threaded row-strip parallel tiled 2D matrix multiplication using `std::thread::scope`.
    pub fn par_matmul(&self, other: &NdArray) -> Self {
        assert!(
            self.shape.len() == 2 && other.shape.len() == 2,
            "ndarray: par_matmul requires two 2D arrays, got shapes {:?} and {:?}",
            self.shape,
            other.shape
        );
        let m = self.shape[0];
        let k = self.shape[1];
        let k2 = other.shape[0];
        let n = other.shape[1];
        assert_eq!(
            k, k2,
            "ndarray: par_matmul inner dimension mismatch: ({m}, {k}) x ({k2}, {n})"
        );

        let mut c = vec![0.0; m * n];
        if m == 0 || k == 0 || n == 0 {
            return Self {
                data: c,
                shape: vec![m, n],
            };
        }

        let num_threads = std::thread::available_parallelism()
            .map(|p| p.get())
            .unwrap_or(1)
            .min(m);

        // Avoid thread-spawn overhead on small matrices.
        if num_threads <= 1 || m.saturating_mul(n).saturating_mul(k) < 32_768 {
            matmul_blocked_kernel(&self.data, &other.data, &mut c, m, k, n);
            return Self {
                data: c,
                shape: vec![m, n],
            };
        }

        let raw_rows = m.div_ceil(num_threads);
        let rows_per_strip = if m >= 4 * num_threads {
            raw_rows.div_ceil(4) * 4
        } else {
            raw_rows
        };

        let a_data = self.data.as_slice();
        let b_data = other.data.as_slice();

        std::thread::scope(|s| {
            let mut row_start = 0usize;
            for c_strip in c.chunks_mut(rows_per_strip * n) {
                let strip_rows = c_strip.len() / n;
                let a_strip = &a_data[row_start * k..(row_start + strip_rows) * k];
                row_start += strip_rows;
                s.spawn(move || {
                    matmul_blocked_kernel(a_strip, b_data, c_strip, strip_rows, k, n);
                });
            }
        });

        Self {
            data: c,
            shape: vec![m, n],
        }
    }
}

impl BagLen for NdArray {
    #[inline]
    fn bag_len(&self) -> i32 {
        self.len()
    }
}

impl fmt::Display for NdArray {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "NdArray(shape={:?}, data=[", self.shape)?;
        let preview = self.data.len().min(16);
        for (i, v) in self.data.iter().take(preview).enumerate() {
            if i > 0 {
                write!(f, ", ")?;
            }
            write!(f, "{v}")?;
        }
        if self.data.len() > preview {
            write!(f, ", ... ({} total)", self.data.len())?;
        }
        write!(f, "])")
    }
}

// ---- Module-level free constructor functions (`std.ndarray.*`) ----

#[inline]
pub fn zeros(shape: &[i32]) -> NdArray {
    NdArray::zeros(shape)
}

#[inline]
pub fn ones(shape: &[i32]) -> NdArray {
    NdArray::ones(shape)
}

#[inline]
pub fn full(shape: &[i32], val: f64) -> NdArray {
    NdArray::full(shape, val)
}

#[inline]
pub fn arange(start: f64, stop: f64, step: f64) -> NdArray {
    NdArray::arange(start, stop, step)
}

#[inline]
pub fn linspace(start: f64, stop: f64, n: i32) -> NdArray {
    NdArray::linspace(start, stop, n)
}

#[inline]
pub fn eye(n: i32) -> NdArray {
    NdArray::eye(n)
}

#[inline]
pub fn from_list(xs: &[f64]) -> NdArray {
    NdArray::from_list(xs)
}

#[inline]
pub fn from_2d(rows: &[Vec<f64>]) -> NdArray {
    NdArray::from_2d(rows)
}

// ---- Declarative `NdArray` operator helpers (distinct rust_fn paths) ----

#[inline]
pub fn nd_add(lhs: &NdArray, rhs: &NdArray) -> NdArray {
    let (data, shape) = broadcast_binary(&lhs.data, &lhs.shape, &rhs.data, &rhs.shape, |a, b| {
        a + b
    });
    NdArray { data, shape }
}

#[inline]
pub fn nd_sub(lhs: &NdArray, rhs: &NdArray) -> NdArray {
    let (data, shape) = broadcast_binary(&lhs.data, &lhs.shape, &rhs.data, &rhs.shape, |a, b| {
        a - b
    });
    NdArray { data, shape }
}

#[inline]
pub fn nd_mul(lhs: &NdArray, rhs: &NdArray) -> NdArray {
    let (data, shape) = broadcast_binary(&lhs.data, &lhs.shape, &rhs.data, &rhs.shape, |a, b| {
        a * b
    });
    NdArray { data, shape }
}

#[inline]
pub fn nd_div(lhs: &NdArray, rhs: &NdArray) -> NdArray {
    let (data, shape) = broadcast_binary(&lhs.data, &lhs.shape, &rhs.data, &rhs.shape, |a, b| {
        a / b
    });
    NdArray { data, shape }
}

#[inline]
pub fn nd_add_scalar(lhs: &NdArray, rhs: f64) -> NdArray {
    NdArray {
        data: lhs.data.iter().map(|&x| x + rhs).collect(),
        shape: lhs.shape.clone(),
    }
}

#[inline]
pub fn nd_sub_scalar(lhs: &NdArray, rhs: f64) -> NdArray {
    NdArray {
        data: lhs.data.iter().map(|&x| x - rhs).collect(),
        shape: lhs.shape.clone(),
    }
}

#[inline]
pub fn nd_mul_scalar(lhs: &NdArray, rhs: f64) -> NdArray {
    NdArray {
        data: lhs.data.iter().map(|&x| x * rhs).collect(),
        shape: lhs.shape.clone(),
    }
}

#[inline]
pub fn nd_div_scalar(lhs: &NdArray, rhs: f64) -> NdArray {
    NdArray {
        data: lhs.data.iter().map(|&x| x / rhs).collect(),
        shape: lhs.shape.clone(),
    }
}

#[inline]
pub fn nd_radd_scalar(lhs: f64, rhs: &NdArray) -> NdArray {
    NdArray {
        data: rhs.data.iter().map(|&x| lhs + x).collect(),
        shape: rhs.shape.clone(),
    }
}

#[inline]
pub fn nd_rsub_scalar(lhs: f64, rhs: &NdArray) -> NdArray {
    NdArray {
        data: rhs.data.iter().map(|&x| lhs - x).collect(),
        shape: rhs.shape.clone(),
    }
}

#[inline]
pub fn nd_rmul_scalar(lhs: f64, rhs: &NdArray) -> NdArray {
    NdArray {
        data: rhs.data.iter().map(|&x| lhs * x).collect(),
        shape: rhs.shape.clone(),
    }
}

#[inline]
pub fn nd_rdiv_scalar(lhs: f64, rhs: &NdArray) -> NdArray {
    NdArray {
        data: rhs.data.iter().map(|&x| lhs / x).collect(),
        shape: rhs.shape.clone(),
    }
}

#[inline]
pub fn nd_neg(operand: &NdArray) -> NdArray {
    NdArray {
        data: operand.data.iter().map(|&x| -x).collect(),
        shape: operand.shape.clone(),
    }
}

#[inline]
pub fn nd_index(base: &NdArray, index: i32) -> f64 {
    base.at(index)
}

// ============================================================================
// IntArray (i32)
// ============================================================================

/// High-speed contiguous row-major N-dimensional `i32` array (`std.ndarray.IntArray`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntArray {
    data: Vec<i32>,
    shape: Vec<usize>,
}

impl IntArray {
    /// Constructs an `IntArray` directly from owned `data` and `shape`.
    #[inline]
    pub fn from_vec_shape(data: Vec<i32>, shape: Vec<usize>) -> Self {
        let expected: usize = shape.iter().product();
        assert_eq!(
            data.len(),
            expected,
            "intarray: data len {} does not match shape {shape:?} (expected {expected})",
            data.len()
        );
        Self { data, shape }
    }

    /// Returns a read-only slice of the underlying contiguous `i32` storage.
    #[inline]
    pub fn data(&self) -> &[i32] {
        &self.data
    }

    /// Returns the shape dimensions as a `usize` slice.
    #[inline]
    pub fn shape_slice(&self) -> &[usize] {
        &self.shape
    }

    // ---- Constructors ----

    /// Creates an integer array filled with `0` of the given `shape`.
    #[inline]
    pub fn zeros(shape: &[i32]) -> Self {
        let (dims, total) = parse_shape(shape);
        Self {
            data: vec![0; total],
            shape: dims,
        }
    }

    /// Creates an integer array filled with `1` of the given `shape`.
    #[inline]
    pub fn ones(shape: &[i32]) -> Self {
        let (dims, total) = parse_shape(shape);
        Self {
            data: vec![1; total],
            shape: dims,
        }
    }

    /// Creates an integer array filled with `val` of the given `shape`.
    #[inline]
    pub fn full(shape: &[i32], val: i32) -> Self {
        let (dims, total) = parse_shape(shape);
        Self {
            data: vec![val; total],
            shape: dims,
        }
    }

    /// Creates a 1D integer array with evenly spaced values in `[start, stop)` by `step`.
    pub fn arange(start: i32, stop: i32, step: i32) -> Self {
        assert!(step != 0, "intarray: arange step must be non-zero");
        if (step > 0 && start >= stop) || (step < 0 && start <= stop) {
            return Self {
                data: Vec::new(),
                shape: vec![0],
            };
        }
        let mut data = Vec::new();
        let mut cur = start;
        while (step > 0 && cur < stop) || (step < 0 && cur > stop) {
            data.push(cur);
            match cur.checked_add(step) {
                Some(next) => cur = next,
                None => break,
            }
        }
        let len = data.len();
        Self {
            data,
            shape: vec![len],
        }
    }

    /// Creates a 1D `IntArray` from a slice of `i32` values.
    #[inline]
    pub fn from_list(xs: &[i32]) -> Self {
        Self {
            data: xs.to_vec(),
            shape: vec![xs.len()],
        }
    }

    // ---- Shape, Indexing & Conversions ----

    /// Returns the dimensions of the array as `List[int]`.
    #[inline]
    pub fn shape(&self) -> Vec<i32> {
        self.shape.iter().map(|&d| d as i32).collect()
    }

    /// Returns the number of dimensions (rank).
    #[inline]
    pub fn ndim(&self) -> i32 {
        self.shape.len() as i32
    }

    /// Returns the total number of elements.
    #[inline]
    pub fn len(&self) -> i32 {
        self.data.len() as i32
    }

    /// Returns `true` if the array contains zero elements.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// Returns a new `IntArray` with the same elements rearranged to `shape`.
    #[inline]
    pub fn reshape(&self, shape: &[i32]) -> Self {
        let new_shape = parse_reshape(shape, self.data.len());
        Self {
            data: self.data.clone(),
            shape: new_shape,
        }
    }

    /// Returns the element at flat index `idx`.
    #[inline]
    pub fn at(&self, idx: i32) -> i32 {
        let i = checked_flat_index(idx, self.data.len());
        self.data[i]
    }

    /// Sets the element at flat index `idx` to `val`.
    #[inline]
    pub fn set(&mut self, idx: i32, val: i32) {
        let i = checked_flat_index(idx, self.data.len());
        self.data[i] = val;
    }

    /// Returns the sum of all elements widened to `i64`.
    #[inline]
    pub fn sum(&self) -> i64 {
        self.data.iter().map(|&x| i64::from(x)).sum()
    }

    /// Returns the minimum element.
    #[inline]
    pub fn min(&self) -> i32 {
        *self
            .data
            .iter()
            .min()
            .expect("intarray: min() called on empty array")
    }

    /// Returns the maximum element.
    #[inline]
    pub fn max(&self) -> i32 {
        *self
            .data
            .iter()
            .max()
            .expect("intarray: max() called on empty array")
    }

    /// Converts this `IntArray` into an `f64` [`NdArray`] preserving shape.
    #[inline]
    pub fn to_ndarray(&self) -> NdArray {
        NdArray {
            data: self.data.iter().map(|&x| f64::from(x)).collect(),
            shape: self.shape.clone(),
        }
    }

    /// Copies the elements into a flat `Vec<i32>` (`List[int]`).
    #[inline]
    pub fn to_list(&self) -> Vec<i32> {
        self.data.clone()
    }
}

impl BagLen for IntArray {
    #[inline]
    fn bag_len(&self) -> i32 {
        self.len()
    }
}

impl fmt::Display for IntArray {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "IntArray(shape={:?}, data=[", self.shape)?;
        let preview = self.data.len().min(16);
        for (i, v) in self.data.iter().take(preview).enumerate() {
            if i > 0 {
                write!(f, ", ")?;
            }
            write!(f, "{v}")?;
        }
        if self.data.len() > preview {
            write!(f, ", ... ({} total)", self.data.len())?;
        }
        write!(f, "])")
    }
}

// ---- Declarative `IntArray` operator helpers (distinct rust_fn paths) ----

#[inline]
pub fn int_add(lhs: &IntArray, rhs: &IntArray) -> IntArray {
    let (data, shape) = broadcast_binary(&lhs.data, &lhs.shape, &rhs.data, &rhs.shape, |a, b| {
        a + b
    });
    IntArray { data, shape }
}

#[inline]
pub fn int_sub(lhs: &IntArray, rhs: &IntArray) -> IntArray {
    let (data, shape) = broadcast_binary(&lhs.data, &lhs.shape, &rhs.data, &rhs.shape, |a, b| {
        a - b
    });
    IntArray { data, shape }
}

#[inline]
pub fn int_mul(lhs: &IntArray, rhs: &IntArray) -> IntArray {
    let (data, shape) = broadcast_binary(&lhs.data, &lhs.shape, &rhs.data, &rhs.shape, |a, b| {
        a * b
    });
    IntArray { data, shape }
}

#[inline]
pub fn int_neg(operand: &IntArray) -> IntArray {
    IntArray {
        data: operand.data.iter().map(|&x| -x).collect(),
        shape: operand.shape.clone(),
    }
}

#[inline]
pub fn int_add_scalar(lhs: &IntArray, rhs: i32) -> IntArray {
    IntArray {
        data: lhs.data.iter().map(|&x| x + rhs).collect(),
        shape: lhs.shape.clone(),
    }
}

#[inline]
pub fn int_sub_scalar(lhs: &IntArray, rhs: i32) -> IntArray {
    IntArray {
        data: lhs.data.iter().map(|&x| x - rhs).collect(),
        shape: lhs.shape.clone(),
    }
}

#[inline]
pub fn int_mul_scalar(lhs: &IntArray, rhs: i32) -> IntArray {
    IntArray {
        data: lhs.data.iter().map(|&x| x * rhs).collect(),
        shape: lhs.shape.clone(),
    }
}

#[inline]
pub fn int_radd_scalar(lhs: i32, rhs: &IntArray) -> IntArray {
    IntArray {
        data: rhs.data.iter().map(|&x| lhs + x).collect(),
        shape: rhs.shape.clone(),
    }
}

#[inline]
pub fn int_rsub_scalar(lhs: i32, rhs: &IntArray) -> IntArray {
    IntArray {
        data: rhs.data.iter().map(|&x| lhs - x).collect(),
        shape: rhs.shape.clone(),
    }
}

#[inline]
pub fn int_rmul_scalar(lhs: i32, rhs: &IntArray) -> IntArray {
    IntArray {
        data: rhs.data.iter().map(|&x| lhs * x).collect(),
        shape: rhs.shape.clone(),
    }
}

#[inline]
pub fn int_index(base: &IntArray, index: i32) -> i32 {
    base.at(index)
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn approx_eq(a: f64, b: f64, eps: f64) -> bool {
        (a - b).abs() <= eps
    }

    fn naive_matmul(a: &NdArray, b: &NdArray) -> NdArray {
        let m = a.shape[0];
        let k = a.shape[1];
        let n = b.shape[1];
        let mut out = vec![0.0; m * n];
        for i in 0..m {
            for j in 0..n {
                let mut acc = 0.0;
                for kk in 0..k {
                    acc += a.data[i * k + kk] * b.data[kk * n + j];
                }
                out[i * n + j] = acc;
            }
        }
        NdArray::from_vec_shape(out, vec![m, n])
    }

    #[test]
    fn constructors_and_shape_ops_work() {
        let z = zeros(&[2, 3]);
        assert_eq!(z.shape(), vec![2, 3]);
        assert_eq!(z.ndim(), 2);
        assert_eq!(z.len(), 6);
        assert_eq!(z.sum(), 0.0);

        let o = ones(&[3]);
        assert_eq!(o.to_list(), vec![1.0, 1.0, 1.0]);

        let f = full(&[2, 2], 7.5);
        assert_eq!(f.at2(1, 1), 7.5);

        let ar = arange(0.0, 1.0, 0.25);
        assert_eq!(ar.to_list(), vec![0.0, 0.25, 0.5, 0.75]);

        let ls = linspace(0.0, 10.0, 5);
        assert_eq!(ls.to_list(), vec![0.0, 2.5, 5.0, 7.5, 10.0]);

        let id = eye(3);
        assert_eq!(id.shape(), vec![3, 3]);
        assert_eq!(id.at2(0, 0), 1.0);
        assert_eq!(id.at2(0, 1), 0.0);
        assert_eq!(id.at2(2, 2), 1.0);

        let mut m = from_2d(&[vec![1.0, 2.0, 3.0], vec![4.0, 5.0, 6.0]]);
        assert_eq!(m.shape(), vec![2, 3]);
        assert_eq!(m.at2(1, 2), 6.0);
        m.set2(1, 2, 99.0);
        assert_eq!(m.at(5), 99.0);
        m.set(0, -1.0);
        assert_eq!(m.at2(0, 0), -1.0);

        let t = m.transpose();
        assert_eq!(t.shape(), vec![3, 2]);
        assert_eq!(t.at2(0, 0), -1.0);
        assert_eq!(t.at2(2, 1), 99.0);

        let flat = t.flatten();
        assert_eq!(flat.shape(), vec![6]);
        let sl = flat.slice_1d(1, 4);
        assert_eq!(sl.shape(), vec![3]);
        assert_eq!(sl.to_list(), vec![4.0, 2.0, 5.0]);

        let reshaped = flat.reshape(&[2, -1]);
        assert_eq!(reshaped.shape(), vec![2, 3]);
    }

    #[test]
    fn broadcasting_ops_cover_2d_and_scalar_orders() {
        // (3, 1) + (1, 4) -> (3, 4)
        let col = from_list(&[10.0, 20.0, 30.0]).reshape(&[3, 1]);
        let row = from_list(&[1.0, 2.0, 3.0, 4.0]).reshape(&[1, 4]);
        let sum = nd_add(&col, &row);
        assert_eq!(sum.shape(), vec![3, 4]);
        assert_eq!(sum.at2(0, 0), 11.0);
        assert_eq!(sum.at2(0, 3), 14.0);
        assert_eq!(sum.at2(2, 2), 33.0);

        // (3, 4) + (4,) -> (3, 4)
        let bias = from_list(&[0.5, 1.0, 1.5, 2.0]);
        let biased = nd_add(&sum, &bias);
        assert_eq!(biased.shape(), vec![3, 4]);
        assert_eq!(biased.at2(1, 1), 23.0);

        // Scalar forward and reverse ops
        let v = from_list(&[2.0, 4.0, 8.0]);
        assert_eq!(nd_add_scalar(&v, 1.0).to_list(), vec![3.0, 5.0, 9.0]);
        assert_eq!(nd_radd_scalar(1.0, &v).to_list(), vec![3.0, 5.0, 9.0]);
        assert_eq!(nd_sub_scalar(&v, 1.0).to_list(), vec![1.0, 3.0, 7.0]);
        assert_eq!(nd_rsub_scalar(10.0, &v).to_list(), vec![8.0, 6.0, 2.0]);
        assert_eq!(nd_mul_scalar(&v, 3.0).to_list(), vec![6.0, 12.0, 24.0]);
        assert_eq!(nd_rmul_scalar(3.0, &v).to_list(), vec![6.0, 12.0, 24.0]);
        assert_eq!(nd_div_scalar(&v, 2.0).to_list(), vec![1.0, 2.0, 4.0]);
        assert_eq!(nd_rdiv_scalar(16.0, &v).to_list(), vec![8.0, 4.0, 2.0]);
        assert_eq!(nd_neg(&v).to_list(), vec![-2.0, -4.0, -8.0]);
        assert_eq!(nd_index(&v, 2), 8.0);
    }

    #[test]
    fn matmul_and_par_matmul_match_naive_on_non_block_sizes() {
        let m = 37usize;
        let k = 53usize;
        let n = 41usize;

        let a_data: Vec<f64> = (0..m * k)
            .map(|i| ((i * 17 + 3) % 29) as f64 * 0.125 - 1.5)
            .collect();
        let b_data: Vec<f64> = (0..k * n)
            .map(|i| ((i * 13 + 7) % 31) as f64 * 0.1 - 1.2)
            .collect();

        let a = NdArray::from_vec_shape(a_data, vec![m, k]);
        let b = NdArray::from_vec_shape(b_data, vec![k, n]);

        let expected = naive_matmul(&a, &b);
        let tiled = a.matmul(&b);
        let parallel = a.par_matmul(&b);

        assert_eq!(tiled.shape(), vec![m as i32, n as i32]);
        assert_eq!(parallel.shape(), vec![m as i32, n as i32]);

        for i in 0..m * n {
            assert!(
                approx_eq(tiled.data[i], expected.data[i], 1e-10),
                "tiled mismatch at {i}: {} vs {}",
                tiled.data[i],
                expected.data[i]
            );
            assert_eq!(
                parallel.data[i], tiled.data[i],
                "par_matmul must match tiled matmul bit-for-bit at {i}"
            );
        }
    }

    #[test]
    fn par_matmul_large_matrix_matches_tiled_exactly() {
        // Large enough to trigger multi-threaded row-strip execution (>= 32_768 FLOPs).
        let m = 97usize;
        let k = 73usize;
        let n = 89usize;

        let a = NdArray::from_vec_shape(
            (0..m * k).map(|i| ((i % 19) as f64) * 0.25 - 2.0).collect(),
            vec![m, k],
        );
        let b = NdArray::from_vec_shape(
            (0..k * n).map(|i| ((i % 23) as f64) * 0.2 - 1.5).collect(),
            vec![k, n],
        );

        let expected = naive_matmul(&a, &b);
        let tiled = a.matmul(&b);
        let parallel = a.par_matmul(&b);

        for i in 0..m * n {
            assert!(approx_eq(tiled.data[i], expected.data[i], 1e-9));
            assert_eq!(parallel.data[i], tiled.data[i]);
        }
    }

    #[test]
    fn reductions_sum_axis_and_math_work() {
        let a = from_2d(&[vec![1.0, 2.0, 3.0], vec![4.0, 5.0, 6.0]]);
        assert_eq!(a.sum(), 21.0);
        assert_eq!(a.mean(), 3.5);
        assert_eq!(a.min(), 1.0);
        assert_eq!(a.max(), 6.0);
        assert_eq!(a.argmax(), 5);
        assert_eq!(a.argmin(), 0);
        assert!(approx_eq(a.var(), 35.0 / 12.0, 1e-12));
        assert!(approx_eq(a.std(), (35.0_f64 / 12.0).sqrt(), 1e-12));

        let s0 = a.sum_axis(0);
        assert_eq!(s0.shape(), vec![3]);
        assert_eq!(s0.to_list(), vec![5.0, 7.0, 9.0]);

        let s1 = a.sum_axis(1);
        assert_eq!(s1.shape(), vec![2]);
        assert_eq!(s1.to_list(), vec![6.0, 15.0]);

        let m0 = a.mean_axis(0);
        assert_eq!(m0.to_list(), vec![2.5, 3.5, 4.5]);
        let m1 = a.mean_axis(1);
        assert_eq!(m1.to_list(), vec![2.0, 5.0]);

        let x = from_list(&[-2.0, 0.0, 3.0]);
        assert_eq!(x.relu().to_list(), vec![0.0, 0.0, 3.0]);
        assert_eq!(x.clip(-1.0, 2.0).to_list(), vec![-1.0, 0.0, 2.0]);
        assert_eq!(x.abs().to_list(), vec![2.0, 0.0, 3.0]);
        assert!(approx_eq(x.sigmoid().at(1), 0.5, 1e-12));
        assert_eq!(x.map(|v| v * v + 1.0).to_list(), vec![5.0, 1.0, 10.0]);

        let u = from_list(&[1.0, 2.0, 3.0, 4.0, 5.0]);
        let v = from_list(&[5.0, 4.0, 3.0, 2.0, 1.0]);
        assert_eq!(u.dot(&v), 35.0);
    }

    #[test]
    fn int_array_ops_and_conversion_work() {
        let a = IntArray::arange(1, 7, 1).reshape(&[2, 3]);
        assert_eq!(a.shape(), vec![2, 3]);
        assert_eq!(a.len(), 6);
        assert_eq!(a.sum(), 21);
        assert_eq!(a.min(), 1);
        assert_eq!(a.max(), 6);

        let b = IntArray::from_list(&[10, 20, 30]).reshape(&[1, 3]);
        let c = int_add(&a, &b);
        assert_eq!(c.to_list(), vec![11, 22, 33, 14, 25, 36]);

        let d = int_rmul_scalar(2, &a);
        assert_eq!(d.to_list(), vec![2, 4, 6, 8, 10, 12]);
        assert_eq!(int_neg(&a).at(0), -1);
        assert_eq!(int_index(&c, 5), 36);

        let nd = a.to_ndarray();
        assert_eq!(nd.shape(), vec![2, 3]);
        assert_eq!(nd.to_list(), vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
    }
}
