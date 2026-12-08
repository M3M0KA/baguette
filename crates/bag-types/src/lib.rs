//! Bidirectional static type inference and checking for Baguette (Lane C).
//!
//! Performs call-graph SCC parameter/return/field inference, automatic generalization with
//! inferred trait bounds, `raises` / `T?` checking, and `.bagi` signature extraction.

use std::collections::{HashMap, HashSet};

use bag_ast::{AstArena, ExprId, Module, PatternId};
use bag_bir::{BagiInterface, BirType, DeriveKind, GenericParam};
use bag_diag::DiagnosticBag;
use bag_resolve::{DefId, ResolvedModule};

/// Fully inferred signature for any function or method (public, private, or generic).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FnSig {
    pub def_id: DefId,
    pub name: String,
    pub is_pub: bool,
    pub is_async: bool,
    pub generics: Vec<GenericParam>,
    /// Present for methods: `(self_param_def_id, receiver_type)`.
    pub self_param: Option<(DefId, BirType)>,
    /// Parameter definitions `(param_def_id, param_name, inferred_type)`.
    pub params: Vec<(DefId, String, BirType)>,
    pub ret_ty: BirType,
    /// Error type from `raises E`, if fallible.
    pub err_ty: Option<BirType>,
}

/// Typed struct field metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldTypeInfo {
    pub def_id: DefId,
    pub name: String,
    pub ty: BirType,
    pub is_pub: bool,
}

/// Typed enum variant metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VariantTypeInfo {
    pub def_id: DefId,
    pub name: String,
    pub fields: Vec<(String, BirType)>,
}

/// Fully inferred type layout for a struct declaration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StructTypeInfo {
    pub def_id: DefId,
    pub name: String,
    pub is_pub: bool,
    pub generics: Vec<GenericParam>,
    pub fields: Vec<FieldTypeInfo>,
    pub derives: Vec<DeriveKind>,
    pub methods: Vec<DefId>,
}

/// Fully inferred type layout for an enum declaration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnumTypeInfo {
    pub def_id: DefId,
    pub name: String,
    pub is_pub: bool,
    pub generics: Vec<GenericParam>,
    pub variants: Vec<VariantTypeInfo>,
    pub derives: Vec<DeriveKind>,
    pub methods: Vec<DefId>,
}

/// Inferred static types and resolution side-tables produced by [`typecheck`] and consumed by
/// `bag-lower` (Lane D).
#[derive(Clone, Debug, Default)]
pub struct TypedModule {
    /// Static type of every expression node.
    pub expr_types: HashMap<ExprId, BirType>,
    /// Static type of every pattern node (`let`, `for`, `match`).
    pub pattern_types: HashMap<PatternId, BirType>,
    /// Static type of value definitions (locals, params, fields, consts, type aliases).
    pub def_types: HashMap<DefId, BirType>,
    /// Full inferred signatures for all functions and methods (including private & generic).
    pub fn_sigs: HashMap<DefId, FnSig>,
    /// Full inferred layouts for all structs (including inferred field types & derives).
    pub structs: HashMap<DefId, StructTypeInfo>,
    /// Full inferred layouts for all enums (including derives).
    pub enums: HashMap<DefId, EnumTypeInfo>,
    /// Monomorphized / inferred generic type arguments supplied at each call expression.
    pub call_type_args: HashMap<ExprId, Vec<BirType>>,
    /// Resolved method [`DefId`] for method-call expressions (`receiver.method(...)`).
    pub method_resolutions: HashMap<ExprId, DefId>,
    /// Fallible call expressions inside `raises` functions that must be wrapped in
    /// `BirExprKind::TryPropagate` (`?`) during lowering.
    pub auto_try_exprs: HashSet<ExprId>,
    /// Extracted public `.bagi` interface, when available.
    pub interface: Option<BagiInterface>,
}

mod checker;
mod infer;
pub mod modules;
mod scc;

/// Type-checks `module` and infers all omitted annotations.
pub fn typecheck(
    arena: &AstArena,
    module: &Module,
    resolved: &ResolvedModule,
    diags: &mut DiagnosticBag,
) -> TypedModule {
    checker::TypeChecker::new(arena, module, resolved, diags).run()
}

#[cfg(test)]
mod tests;
