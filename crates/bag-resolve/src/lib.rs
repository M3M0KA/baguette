//! Name and module resolution for Baguette (Lane C).
//!
//! Produces a [`ResolvedModule`] containing complete definition metadata (`DefInfo`), expression/
//! pattern/type resolutions, and local-introduction markers so `bag-types` (Lane C) and
//! `bag-lower` (Lane D) can operate cleanly in parallel.

use std::collections::HashMap;

use bag_ast::{AstArena, ExprId, ItemId, Module, PatternId, StmtId, Symbol, TypeId};
use bag_diag::DiagnosticBag;
use bag_span::Span;

/// Resolved definition identifier across items, methods, params, locals, variants, and builtins.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DefId(pub u32);

impl DefId {
    #[inline]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// Category of a resolved definition.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum DefKind {
    Fn,
    Method,
    Struct,
    Enum,
    Variant,
    Protocol,
    TypeAlias,
    TypeParam,
    Field,
    Param,
    SelfParam,
    Local,
    Const,
    Import,
    /// Compiler/runtime builtin (`print`, `println`, `len`, `range`, etc.).
    Builtin,
}

/// Metadata for a single resolved [`DefId`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DefInfo {
    pub id: DefId,
    pub name: String,
    pub symbol: Option<Symbol>,
    pub kind: DefKind,
    /// Owning definition (e.g. parent enum for a `Variant`, parent struct/enum/protocol for a
    /// `Method`/`Field`, or parent function for a `Param`/`Local`).
    pub parent: Option<DefId>,
    pub is_pub: bool,
    pub span: Span,
}

/// Complete name-resolution map produced by [`resolve`] and consumed by `bag-types` & `bag-lower`.
#[derive(Clone, Debug, Default)]
pub struct ResolvedModule {
    /// Table of all allocated definitions, indexed directly by [`DefId::index`].
    pub defs: Vec<DefInfo>,
    /// Top-level module scope bindings (`name -> DefId`).
    pub top_level_defs: HashMap<Symbol, DefId>,
    /// Mapping from top-level/nested [`ItemId`] declarations to their [`DefId`].
    pub item_defs: HashMap<ItemId, DefId>,
    /// Mapping from non-`ItemId` declaration spans (`FnDecl` methods inside structs/enums/impls,
    /// `Param`, `SelfParam`, `FieldDecl`, `VariantDecl`, `GenericParam`, `ExceptClause`,
    /// `WithItem`) to their [`DefId`].
    pub decl_defs: HashMap<Span, DefId>,
    /// `StmtKind::Assign` statements that introduce a new local variable (`BirStmtKind::Let`)
    /// rather than reassigning an existing local (`BirStmtKind::Assign`).
    pub local_intro_stmts: HashMap<StmtId, DefId>,
    /// Resolved references in expression position (`Ident`, `Path`, `SelfExpr`, etc.).
    pub expr_resolutions: HashMap<ExprId, DefId>,
    /// Resolved bindings or variant constructors in pattern position (`let`, `for`, `match`).
    pub pattern_resolutions: HashMap<PatternId, DefId>,
    /// Resolved named type references in type annotations (`TypeKind::Named`).
    pub type_resolutions: HashMap<TypeId, DefId>,
}

impl ResolvedModule {
    /// Allocates a new [`DefInfo`] and returns its assigned [`DefId`].
    pub fn alloc_def(
        &mut self,
        name: impl Into<String>,
        symbol: Option<Symbol>,
        kind: DefKind,
        parent: Option<DefId>,
        is_pub: bool,
        span: Span,
    ) -> DefId {
        let id = DefId(self.defs.len() as u32);
        self.defs.push(DefInfo {
            id,
            name: name.into(),
            symbol,
            kind,
            parent,
            is_pub,
            span,
        });
        id
    }

    /// Looks up [`DefInfo`] by [`DefId`].
    #[inline]
    pub fn def(&self, id: DefId) -> &DefInfo {
        &self.defs[id.index()]
    }

    /// Returns `true` if `stmt` introduces a new local binding.
    #[inline]
    pub fn introduces_local(&self, stmt: StmtId) -> Option<DefId> {
        self.local_intro_stmts.get(&stmt).copied()
    }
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
