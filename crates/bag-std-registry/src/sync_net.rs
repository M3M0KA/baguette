//! Lane 3 (`stdlib-sync-net`) domain registry stub: `std.sync` (`channel`, `Sender`, `Receiver`,
//! `AtomicI32`, `AtomicBool`, `Barrier`) and `std.net` (`TcpListener`, `TcpStream`, `UdpSocket`).

use crate::StdModuleSpec;

/// Returns domain module specifications owned by Lane 3 (`stdlib-sync-net`).
pub fn register() -> Vec<StdModuleSpec> {
    Vec::new()
}
