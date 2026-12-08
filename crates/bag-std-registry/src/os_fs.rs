//! Lane 1 (`stdlib-os-fs`) domain registry stub: `std.path`, `std.fs`, `std.os`, `std.env`,
//! `std.process`, `std.time`.

use crate::StdModuleSpec;

/// Returns domain module specifications owned by Lane 1 (`stdlib-os-fs`).
pub fn register() -> Vec<StdModuleSpec> {
    Vec::new()
}
