//! Lane 2 (`lib-ndarray`) domain registry: `std.ndarray` (`NdArray`, `IntArray`, math & matmul).
//!
//! Phase M7-0 stub: Lane 2 exclusively owns this file and registers `NdArray` / `IntArray` with
//! declarative `StdOpSpec` operator overloads (`+`, `-`, `*`, `/`, unary `-`, indexing).

use crate::StdModuleSpec;

/// Returns domain module specifications owned by Lane 2 (`lib-ndarray`).
pub fn register() -> Vec<StdModuleSpec> {
    Vec::new()
}
