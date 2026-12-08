//! Lane 4 (`lib-parallel`) domain registry: `std.parallel` scoped thread-pool data parallelism.
//!
//! Phase M7-0 stub: Lane 4 exclusively owns this file and registers `par_map`, `par_filter`,
//! `par_reduce`, `par_for_each`, `par_sort`, `par_sum_int`, `par_sum_f64`, and `num_threads`.

use crate::StdModuleSpec;

/// Returns domain module specifications owned by Lane 4 (`lib-parallel`).
pub fn register() -> Vec<StdModuleSpec> {
    Vec::new()
}
