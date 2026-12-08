//! Lane 1 (`lib-async`) domain registry: `std.async` runtime, timers, channels & async TCP.
//!
//! Phase M7-0 stub: Lane 1 exclusively owns this file and registers `std.async` functions
//! (`block_on`, `spawn_task`, `sleep_ms`, `yield_now`, `join_all`, `timeout_ms`) and awaitable
//! types (`Task[T]` with `future_output: Some(T)`, `AsyncChannel`, `AsyncTcpListener`,
//! `AsyncTcpStream`).

use crate::StdModuleSpec;

/// Returns domain module specifications owned by Lane 1 (`lib-async`).
pub fn register() -> Vec<StdModuleSpec> {
    Vec::new()
}
