//! Bidirectional static type inference and checking for Baguette (Lane C).
//!
//! Performs call-graph SCC parameter/return/field inference, automatic generalization with
//! inferred trait bounds, `raises` / `T?` checking, and `.bagi` signature extraction.

use std::collections::HashMap;

use bag_ast::{AstArena, ExprId, Module};
use bag_bir::{BagiInterface, BirType};
use bag_diag::DiagnosticBag;
use bag_resolve::{DefId, ResolvedModule};

/// Inferred static types for a resolved module.
#[derive(Clone, Debug, Default)]
pub struct TypedModule {
    pub expr_types: HashMap<ExprId, BirType>,
    pub def_types: HashMap<DefId, BirType>,
    pub interface: Option<BagiInterface>,
}

/// Type-checks `module` and infers all omitted annotations.
///
/// Phase 0 stub — Lane C replaces this implementation.
pub fn typecheck(
    _arena: &AstArena,
    _module: &Module,
    _resolved: &ResolvedModule,
    _diags: &mut DiagnosticBag,
) -> TypedModule {
    TypedModule::default()
}
