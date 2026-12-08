//! Lane 3 (`lib-dataframe`) domain registry: `std.dataframe` (`DataFrame`, `Series`, joins, CSV/JSON).
//!
//! Phase M7-0 stub: Lane 3 exclusively owns this file and registers `DataFrame` / `Series` with
//! declarative `StdOpSpec` operator overloads and column indexing.

use crate::StdModuleSpec;

/// Returns domain module specifications owned by Lane 3 (`lib-dataframe`).
pub fn register() -> Vec<StdModuleSpec> {
    Vec::new()
}
