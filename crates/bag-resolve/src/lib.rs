//! Name and module resolution for Baguette (Lane C).

use std::collections::HashMap;

use bag_ast::{AstArena, ExprId, ItemId, Module, Symbol};
use bag_diag::DiagnosticBag;

/// Resolved definition identifier across items, locals, parameters, and imports.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DefId(pub u32);

/// Resolution map produced by [`resolve`].
#[derive(Clone, Debug, Default)]
pub struct ResolvedModule {
    pub top_level_defs: HashMap<Symbol, DefId>,
    pub item_defs: HashMap<ItemId, DefId>,
    pub expr_resolutions: HashMap<ExprId, DefId>,
}

/// Resolves names, scopes, and imports within `module`.
///
/// Phase 0 stub — Lane C replaces this implementation.
pub fn resolve(
    _arena: &AstArena,
    _module: &Module,
    _diags: &mut DiagnosticBag,
) -> ResolvedModule {
    ResolvedModule::default()
}
