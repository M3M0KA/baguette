//! Lane 6 (`lib-http`) domain registry stub: `std.http` (HTTP/1.1 client & threaded server).

use crate::StdModuleSpec;

/// Returns domain module specifications owned by Lane 6 (`lib-http`).
pub fn register() -> Vec<StdModuleSpec> {
    Vec::new()
}
