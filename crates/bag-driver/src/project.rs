//! Multi-file `.bag` project discovery and compilation hooks for Lane 7 (`modules`).
//!
//! Phase M6-0 freezes this module path and hook entry points so Lane 7 can implement recursive
//! local `.bag` module discovery, cycle detection, `.bagi` cross-module typechecking, and
//! multi-module Rust codegen without modifying `crates/bag-driver/src/lib.rs`.

use std::path::Path;

use bag_ast::{AstArena, ImportKind, ItemKind, Module};
use bag_std_registry::StdRegistry;

use crate::{CompileOptions, CompileResult};

/// Returns `true` if `module` declares at least one local `.bag` module import (i.e. neither
/// `std.*`, `rust.*`, `bag_std`, nor a known single-segment `StdRegistry` module like `fs`).
pub fn has_local_imports(arena: &AstArena, module: &Module) -> bool {
    let reg = StdRegistry::global();
    for &item_id in &module.items {
        if let ItemKind::Import(decl) = &arena.item(item_id).kind {
            let path = match &decl.kind {
                ImportKind::Module { path, .. } | ImportKind::From { path, .. } => path,
            };
            if path.is_empty() {
                continue;
            }
            let first = arena.resolve(path[0]);
            if matches!(first, "std" | "rust" | "bag_std") {
                continue;
            }
            if path.len() == 1 && reg.get_module(first).is_some() {
                continue;
            }
            return true;
        }
    }
    false
}

/// Compiles a multi-file Baguette project rooted at `entry_path` (Lane 7 hook).
///
/// Phase M6-0 stub falls back to single-file [`crate::compile_source`]; Lane 7 replaces this body
/// with full module graph resolution, cycle detection, `.bagi` propagation, and `emit_multi_module`.
pub fn compile_project(
    entry_path: &Path,
    entry_source: &str,
    _project_root: &Path,
    opts: &CompileOptions,
) -> Result<CompileResult, String> {
    let display_name = entry_path.to_string_lossy().replace('\\', "/");
    Ok(crate::compile_source(&display_name, entry_source, opts))
}
