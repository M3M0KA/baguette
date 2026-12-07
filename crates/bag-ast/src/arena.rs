//! Arena storage and typed node handles for the Baguette AST.

use std::fmt;

use crate::interner::{Interner, Symbol};
use crate::nodes::{Expr, Item, Pattern, Stmt, TypeExpr};

macro_rules! define_id {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
        #[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(pub u32);

        impl $name {
            /// Returns the backing arena index for this node id.
            #[inline]
            pub const fn index(self) -> usize {
                self.0 as usize
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}#{}", stringify!($name), self.0)
            }
        }
    };
}

define_id!(ExprId, "Typed handle to an [`Expr`] in [`AstArena`].");
define_id!(StmtId, "Typed handle to a [`Stmt`] in [`AstArena`].");
define_id!(TypeId, "Typed handle to a [`TypeExpr`] in [`AstArena`].");
define_id!(PatternId, "Typed handle to a [`Pattern`] in [`AstArena`].");
define_id!(ItemId, "Typed handle to an [`Item`] in [`AstArena`].");

/// Contiguous arena owning all AST nodes and interned symbols for a parsed module.
#[derive(Clone, Debug, Default)]
pub struct AstArena {
    pub interner: Interner,
    exprs: Vec<Expr>,
    stmts: Vec<Stmt>,
    types: Vec<TypeExpr>,
    patterns: Vec<Pattern>,
    items: Vec<Item>,
}

impl AstArena {
    /// Creates an empty `AstArena`.
    pub fn new() -> Self {
        Self::default()
    }

    /// Interns a string into this arena's [`Interner`].
    #[inline]
    pub fn intern(&mut self, s: &str) -> Symbol {
        self.interner.intern(s)
    }

    /// Resolves a [`Symbol`] from this arena's [`Interner`].
    #[inline]
    pub fn resolve(&self, sym: Symbol) -> &str {
        self.interner.resolve(sym)
    }

    /// Allocates an [`Expr`] and returns its [`ExprId`].
    #[inline]
    pub fn alloc_expr(&mut self, expr: Expr) -> ExprId {
        let id = ExprId(self.exprs.len() as u32);
        self.exprs.push(expr);
        id
    }

    /// Allocates a [`Stmt`] and returns its [`StmtId`].
    #[inline]
    pub fn alloc_stmt(&mut self, stmt: Stmt) -> StmtId {
        let id = StmtId(self.stmts.len() as u32);
        self.stmts.push(stmt);
        id
    }

    /// Allocates a [`TypeExpr`] and returns its [`TypeId`].
    #[inline]
    pub fn alloc_type(&mut self, ty: TypeExpr) -> TypeId {
        let id = TypeId(self.types.len() as u32);
        self.types.push(ty);
        id
    }

    /// Allocates a [`Pattern`] and returns its [`PatternId`].
    #[inline]
    pub fn alloc_pattern(&mut self, pat: Pattern) -> PatternId {
        let id = PatternId(self.patterns.len() as u32);
        self.patterns.push(pat);
        id
    }

    /// Allocates an [`Item`] and returns its [`ItemId`].
    #[inline]
    pub fn alloc_item(&mut self, item: Item) -> ItemId {
        let id = ItemId(self.items.len() as u32);
        self.items.push(item);
        id
    }

    #[inline]
    pub fn expr(&self, id: ExprId) -> &Expr {
        &self.exprs[id.index()]
    }

    #[inline]
    pub fn expr_mut(&mut self, id: ExprId) -> &mut Expr {
        &mut self.exprs[id.index()]
    }

    #[inline]
    pub fn stmt(&self, id: StmtId) -> &Stmt {
        &self.stmts[id.index()]
    }

    #[inline]
    pub fn stmt_mut(&mut self, id: StmtId) -> &mut Stmt {
        &mut self.stmts[id.index()]
    }

    #[inline]
    pub fn ty(&self, id: TypeId) -> &TypeExpr {
        &self.types[id.index()]
    }

    #[inline]
    pub fn ty_mut(&mut self, id: TypeId) -> &mut TypeExpr {
        &mut self.types[id.index()]
    }

    #[inline]
    pub fn pattern(&self, id: PatternId) -> &Pattern {
        &self.patterns[id.index()]
    }

    #[inline]
    pub fn pattern_mut(&mut self, id: PatternId) -> &mut Pattern {
        &mut self.patterns[id.index()]
    }

    #[inline]
    pub fn item(&self, id: ItemId) -> &Item {
        &self.items[id.index()]
    }

    #[inline]
    pub fn item_mut(&mut self, id: ItemId) -> &mut Item {
        &mut self.items[id.index()]
    }

    #[inline]
    pub fn expr_count(&self) -> usize {
        self.exprs.len()
    }

    #[inline]
    pub fn stmt_count(&self) -> usize {
        self.stmts.len()
    }

    #[inline]
    pub fn type_count(&self) -> usize {
        self.types.len()
    }

    #[inline]
    pub fn pattern_count(&self) -> usize {
        self.patterns.len()
    }

    #[inline]
    pub fn item_count(&self) -> usize {
        self.items.len()
    }
}
