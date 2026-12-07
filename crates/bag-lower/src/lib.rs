//! AST + typed metadata lowering to Baguette IR (BIR) (Lane D).

use bag_ast::{AstArena, Module};
use bag_bir::BirModule;
use bag_diag::DiagnosticBag;
use bag_resolve::ResolvedModule;
use bag_types::TypedModule;

/// Lowers a resolved, type-checked AST into an unannotated [`BirModule`].
///
/// Phase 0 stub — Lane D replaces this implementation.
pub fn lower(
    module_name: &str,
    _arena: &AstArena,
    module: &Module,
    _resolved: &ResolvedModule,
    _typed: &TypedModule,
    _diags: &mut DiagnosticBag,
) -> BirModule {
    BirModule::new(module_name, module.file)
}
