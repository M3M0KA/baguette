//! Cross-module type checking hooks for Lane 7 (`modules`).
//!
//! Phase M6-0 freezes this module path and stub data structures so Lane 7 can load `.bagi`
//! interfaces for imported local `.bag` modules and type-check cross-module calls without
//! modifying `crates/bag-types/src/checker.rs`.

use std::collections::HashMap;

use bag_ast::{AstArena, Module};
use bag_bir::BagiInterface;
use bag_diag::DiagnosticBag;
use bag_resolve::ResolvedModule;

use crate::TypedModule;

/// Map of local module path (`["utils"]`, `["models", "user"]`) -> compiled `.bagi` interface.
#[derive(Clone, Debug, Default)]
pub struct ExternalModuleInterfaces {
    pub interfaces: HashMap<Vec<String>, BagiInterface>,
}

impl ExternalModuleInterfaces {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, path: Vec<String>, interface: BagiInterface) {
        self.interfaces.insert(path, interface);
    }

    pub fn get(&self, path: &[String]) -> Option<&BagiInterface> {
        self.interfaces.get(path)
    }
}

/// Type-checks `module` with optional external local-module `.bagi` interfaces (hook for Lane 7).
pub fn typecheck_with_external_modules(
    arena: &AstArena,
    module: &Module,
    resolved: &ResolvedModule,
    _externals: &ExternalModuleInterfaces,
    diags: &mut DiagnosticBag,
) -> TypedModule {
    crate::typecheck(arena, module, resolved, diags)
}
