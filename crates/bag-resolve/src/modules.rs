//! Multi-file module resolution hooks for Lane 7 (`modules`).
//!
//! Phase M6-0 freezes this module path and stub data structures so Lane 7 can implement
//! cross-file `.bag` import resolution, visibility checking, and cycle detection without
//! modifying `crates/bag-resolve/src/resolver.rs`.

use std::collections::HashMap;

use bag_ast::{AstArena, Module};
use bag_diag::DiagnosticBag;

use crate::{DefKind, ResolvedModule};

/// Exported item metadata from an external local `.bag` module (populated by Lane 7).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalItemInfo {
    pub name: String,
    pub kind: DefKind,
    pub is_pub: bool,
}

/// Map of module path (`["models", "user"]`) -> exported items, supplied by multi-module driver.
#[derive(Clone, Debug, Default)]
pub struct ExternalModuleTable {
    pub modules: HashMap<Vec<String>, Vec<ExternalItemInfo>>,
}

impl ExternalModuleTable {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert_module(&mut self, path: Vec<String>, exports: Vec<ExternalItemInfo>) {
        self.modules.insert(path, exports);
    }

    pub fn get_module(&self, path: &[String]) -> Option<&[ExternalItemInfo]> {
        self.modules.get(path).map(Vec::as_slice)
    }
}

/// Resolves a module with optional external local-module export tables (hook for Lane 7).
pub fn resolve_with_external_modules(
    arena: &AstArena,
    module: &Module,
    _externals: &ExternalModuleTable,
    diags: &mut DiagnosticBag,
) -> ResolvedModule {
    crate::resolve(arena, module, diags)
}
