//! External Rust crate (`crates.io` / path) Cargo bridge hooks for Lane 8 (`crate-interop`).
//!
//! Phase M6-0 freezes this module path and hook interface so Lane 8 can synthesize a cached Cargo
//! project when `bag.toml` declares `[dependencies]`, parse `.bagi` shims, and invoke `cargo build`
//! without modifying `crates/bag-driver/src/lib.rs` (direct `rustc --extern bag_std=...` remains
//! the fast default when `[dependencies]` is empty).

use std::path::{Path, PathBuf};

use crate::manifest::BagManifest;
use crate::{BuildOptions, CompileResult};

/// Result of compiling via the cached Cargo bridge.
#[derive(Clone, Debug)]
pub struct CargoBridgeOutput {
    pub binary_path: Option<PathBuf>,
    pub cache_hit: bool,
    pub tool_args: Vec<String>,
}

/// Returns `true` when `manifest` declares external Rust crate dependencies requiring the Cargo bridge.
pub fn should_use_cargo_bridge(manifest: Option<&BagManifest>) -> bool {
    manifest.is_some_and(|m| !m.dependencies.is_empty())
}

/// Builds `compile`'s emitted Rust source via a synthesized cached Cargo workspace (Lane 8 hook).
#[allow(clippy::too_many_arguments)]
pub fn build_with_cargo_bridge(
    _compile: &mut CompileResult,
    _opts: &BuildOptions,
    _manifest: &BagManifest,
    _project_root: &Path,
    _effective_release: bool,
    _binary_path: &Path,
    _cache_dir: &Path,
) -> Result<CargoBridgeOutput, String> {
    Err(
        "Cargo bridge for `[dependencies]` is stubbed in Phase M6-0 and implemented by Lane 8 (`crate-interop`)"
            .to_owned(),
    )
}
