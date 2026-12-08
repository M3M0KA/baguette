//! Lane 2 (`stdlib-collections`) domain registry stub: `Set[T]`, `BTreeMap[K,V]`, `Deque[T]`,
//! `Heap[T]`, `std.iter`, expanded `std.math`, `std.parse`, and `str` methods.

use crate::StdModuleSpec;

/// Returns domain module specifications owned by Lane 2 (`stdlib-collections`).
pub fn register() -> Vec<StdModuleSpec> {
    Vec::new()
}
