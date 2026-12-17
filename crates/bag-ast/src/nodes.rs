//! Style-agnostic AST node definitions covering the full Baguette v0 grammar.

use bag_span::{FileId, Span};

use crate::arena::{ExprId, ItemId, PatternId, StmtId, TypeId};
use crate::interner::Symbol;

/// Top-level parsed module corresponding to one `.bag` source file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Module {
    pub file: FileId,
    pub items: Vec<ItemId>,
    pub span: Span,
}

/// Visibility modifier (`pub` vs module-private).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Default)]
pub enum Visibility {
    #[default]
    Private,
    Public,
}

impl Visibility {
    #[inline]
    pub const fn is_pub(self) -> bool {
        matches!(self, Visibility::Public)
    }
}

/// A sequence of statements forming a block (from either indent or brace syntax).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    pub stmts: Vec<StmtId>,
    pub tail: Option<ExprId>,
    pub span: Span,
}

/// A generic type parameter with optional explicit protocol/trait bounds (`T: Display + Clone`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GenericParam {
    pub name: Symbol,
    pub bounds: Vec<TypeId>,
    pub span: Span,
}

/// `self` receiver parameter on a method (borrow/mut mode is inferred later).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct SelfParam {
    pub span: Span,
}

/// Function or method parameter (type annotation is optional).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Param {
    pub name: Symbol,
    pub ty: Option<TypeId>,
    pub default: Option<ExprId>,
    pub span: Span,
}

/// Top-level or nested declaration item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub kind: ItemKind,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ItemKind {
    Fn(FnDecl),
    Struct(StructDecl),
    Enum(EnumDecl),
    Protocol(ProtocolDecl),
    Impl(ImplDecl),
    TypeAlias(TypeAliasDecl),
    Const(ConstDecl),
    Import(ImportDecl),
    InlineRust {
        code: Symbol,
    },
    /// Parser error-recovery placeholder.
    Error,
}

/// Function or method declaration (`[async] def name[T](...) -> R raises E: ...`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FnDecl {
    pub vis: Visibility,
    pub is_async: bool,
    pub name: Symbol,
    pub generics: Vec<GenericParam>,
    pub self_param: Option<SelfParam>,
    pub params: Vec<Param>,
    pub ret_ty: Option<TypeId>,
    pub raises_ty: Option<TypeId>,
    /// `None` for protocol method signatures without a default implementation.
    pub body: Option<Block>,
    pub span: Span,
}

/// Struct declaration with fields (annotations optional) and inline methods.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StructDecl {
    pub vis: Visibility,
    pub name: Symbol,
    pub generics: Vec<GenericParam>,
    pub protocols: Vec<TypeId>,
    pub fields: Vec<FieldDecl>,
    pub methods: Vec<FnDecl>,
    pub span: Span,
}

/// Struct field declaration (`x: f64` or inferred `x = 0`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldDecl {
    pub vis: Visibility,
    pub name: Symbol,
    pub ty: Option<TypeId>,
    pub default: Option<ExprId>,
    pub span: Span,
}

/// Algebraic enum declaration with unit, tuple, or named-field variants plus methods.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnumDecl {
    pub vis: Visibility,
    pub name: Symbol,
    pub generics: Vec<GenericParam>,
    pub variants: Vec<VariantDecl>,
    pub methods: Vec<FnDecl>,
    pub span: Span,
}

/// One enum variant (`Circle(r: f64)`, `Rect(w: f64, h: f64)`, `DivZero`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VariantDecl {
    pub name: Symbol,
    pub fields: VariantFields,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VariantFields {
    Unit,
    /// Parenthesized fields, optionally named (`Circle(r: f64)` or `Some(T)`).
    Tuple(Vec<VariantField>),
    /// Block/struct-style variant fields.
    Struct(Vec<FieldDecl>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VariantField {
    pub name: Option<Symbol>,
    pub ty: TypeId,
    pub span: Span,
}

/// Protocol (trait) declaration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProtocolDecl {
    pub vis: Visibility,
    pub name: Symbol,
    pub generics: Vec<GenericParam>,
    pub super_protocols: Vec<TypeId>,
    pub methods: Vec<FnDecl>,
    pub span: Span,
}

/// Standalone `impl` block (optional alternative to inline struct/enum methods).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImplDecl {
    pub generics: Vec<GenericParam>,
    pub protocol: Option<TypeId>,
    pub target: TypeId,
    pub methods: Vec<FnDecl>,
    pub span: Span,
}

/// Type alias (`type UserId = i64`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypeAliasDecl {
    pub vis: Visibility,
    pub name: Symbol,
    pub generics: Vec<GenericParam>,
    pub ty: TypeId,
    pub span: Span,
}

/// Module-level constant (`const PI: f64 = 3.14159`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConstDecl {
    pub vis: Visibility,
    pub name: Symbol,
    pub ty: Option<TypeId>,
    pub value: ExprId,
    pub span: Span,
}

/// Import declaration (`import a.b as c` or `from a.b import x, y as z`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportDecl {
    pub kind: ImportKind,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImportKind {
    Module {
        path: Vec<Symbol>,
        alias: Option<Symbol>,
    },
    From {
        path: Vec<Symbol>,
        items: Vec<ImportItem>,
        wildcard: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportItem {
    pub name: Symbol,
    pub alias: Option<Symbol>,
    pub span: Span,
}

// ============================================================================
// Type expressions
// ============================================================================

/// Syntactic type annotation node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypeExpr {
    pub kind: TypeKind,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TypeKind {
    /// Named or generic type (`int`, `i32`, `str`, `Point`, `Map[str, i32]`).
    Named {
        path: Vec<Symbol>,
        args: Vec<TypeId>,
    },
    /// Nullable / optional sugar `T?` (lowers to `Option<T>`).
    Optional(TypeId),
    /// List type `[T]` or `list[T]`.
    List(TypeId),
    /// Dictionary type `{K: V}` or `dict[K, V]`.
    Dict { key: TypeId, value: TypeId },
    /// Tuple type `(A, B)`.
    Tuple(Vec<TypeId>),
    /// Function type `(A, B) -> C raises E`.
    Fn {
        params: Vec<TypeId>,
        ret: Option<TypeId>,
        raises: Option<TypeId>,
    },
    /// Explicit heap allocation `box[T]`.
    Box(TypeId),
    /// Explicit shared pointer `shared[T]`.
    Shared(TypeId),
    /// Unit type `()`.
    Unit,
    /// `Self` type inside struct/enum/protocol.
    SelfType,
    /// Explicit inference placeholder `_`.
    Infer,
    /// Parser error-recovery placeholder.
    Error,
}

// ============================================================================
// Patterns
// ============================================================================

/// Pattern used in `match`, `for`, and destructuring assignments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pattern {
    pub kind: PatternKind,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PatternKind {
    Wildcard,
    Ident(Symbol),
    Literal(Literal),
    Tuple(Vec<PatternId>),
    /// Enum variant or struct positional/named pattern (`Circle(r)`, `Point(x: a, y: b)`).
    Variant {
        path: Vec<Symbol>,
        fields: Vec<FieldPattern>,
        has_rest: bool,
    },
    /// Alternation pattern `A | B`.
    Or(Vec<PatternId>),
    /// Range pattern `0..10` or `0..=10`.
    Range {
        start: Option<ExprId>,
        end: Option<ExprId>,
        inclusive: bool,
    },
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldPattern {
    /// `None` for positional matching (`Circle(r)`), `Some(field)` for named (`Point(x: px)`).
    pub name: Option<Symbol>,
    pub pattern: PatternId,
    pub span: Span,
}

// ============================================================================
// Statements
// ============================================================================

/// Statement inside a [`Block`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StmtKind {
    /// Explicit or pattern-destructuring binding (`let (a, b) = pair`, `x: i32 = 1`).
    Let {
        pattern: PatternId,
        ty: Option<TypeId>,
        value: ExprId,
    },
    /// Assignment (`x = 1`, `p.x = 2`, `x: f64 = 1.0`).
    /// Name resolution distinguishes new local introduction from reassignment.
    Assign {
        target: ExprId,
        ty: Option<TypeId>,
        value: ExprId,
    },
    /// Compound assignment (`self.x *= k`, `total += n`).
    AugAssign {
        target: ExprId,
        op: AugAssignOp,
        value: ExprId,
    },
    Expr(ExprId),
    Return(Option<ExprId>),
    Raise(ExprId),
    Break(Option<ExprId>),
    Continue,
    Pass,
    If {
        cond: ExprId,
        then_block: Block,
        elifs: Vec<(ExprId, Block)>,
        else_block: Option<Block>,
    },
    While {
        cond: ExprId,
        body: Block,
    },
    For {
        pattern: PatternId,
        iter: ExprId,
        body: Block,
    },
    Match {
        scrutinee: ExprId,
        arms: Vec<MatchArm>,
    },
    Try {
        body: Block,
        excepts: Vec<ExceptClause>,
        finally: Option<Block>,
    },
    With {
        items: Vec<WithItem>,
        body: Block,
    },
    Spawn {
        body: Block,
    },
    Unsafe {
        body: Block,
    },
    InlineRust {
        code: Symbol,
    },
    /// Nested item declaration inside a block.
    Item(ItemId),
    Error,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum AugAssignOp {
    Add,
    Sub,
    Mul,
    Div,
    FloorDiv,
    Mod,
    Pow,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatchArm {
    pub pattern: PatternId,
    pub guard: Option<ExprId>,
    pub body: Block,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExceptClause {
    pub ty: Option<TypeId>,
    pub binding: Option<Symbol>,
    pub body: Block,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WithItem {
    pub expr: ExprId,
    pub binding: Option<Symbol>,
    pub span: Span,
}

// ============================================================================
// Expressions
// ============================================================================

/// Literal value stored with raw interned text for lossless range/type checking.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum Literal {
    Int(Symbol),
    Float(Symbol),
    Str(Symbol),
    Char(char),
    Bool(bool),
    None,
}

/// Segment inside an interpolated f-string (`f"hi {name:>10}"`).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum FStringSegment {
    Literal(Symbol),
    Expr {
        expr: ExprId,
        format_spec: Option<Symbol>,
    },
}

/// Argument passed at a function/method/constructor call site.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct CallArg {
    pub name: Option<Symbol>,
    pub value: ExprId,
    pub span: Span,
}

/// Single `for pattern in iter [if cond]` clause inside a list or dict comprehension.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct CompClause {
    pub pattern: PatternId,
    pub iter: ExprId,
    pub cond: Option<ExprId>,
    pub span: Span,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum UnaryOp {
    Neg,
    Pos,
    Not,
    BitNot,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    FloorDiv,
    Mod,
    Pow,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    Is,
    IsNot,
    In,
    NotIn,
}

/// Expression node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExprKind {
    Literal(Literal),
    Ident(Symbol),
    SelfExpr,
    Path(Vec<Symbol>),
    FString(Vec<FStringSegment>),
    Unary {
        op: UnaryOp,
        operand: ExprId,
    },
    Binary {
        op: BinaryOp,
        lhs: ExprId,
        rhs: ExprId,
    },
    Call {
        callee: ExprId,
        type_args: Vec<TypeId>,
        args: Vec<CallArg>,
    },
    Field {
        object: ExprId,
        field: Symbol,
    },
    Index {
        object: ExprId,
        index: ExprId,
    },
    Slice {
        object: ExprId,
        start: Option<ExprId>,
        end: Option<ExprId>,
        step: Option<ExprId>,
    },
    Range {
        start: Option<ExprId>,
        end: Option<ExprId>,
        inclusive: bool,
    },
    Tuple(Vec<ExprId>),
    List(Vec<ExprId>),
    Dict(Vec<(ExprId, ExprId)>),
    ListComp {
        element: ExprId,
        clauses: Vec<CompClause>,
    },
    DictComp {
        key: ExprId,
        value: ExprId,
        clauses: Vec<CompClause>,
    },
    Lambda {
        params: Vec<Param>,
        ret_ty: Option<TypeId>,
        body: ExprId,
    },
    IfExpr {
        cond: ExprId,
        then_expr: ExprId,
        else_expr: ExprId,
    },
    MatchExpr {
        scrutinee: ExprId,
        arms: Vec<MatchArm>,
    },
    Block(Block),
    TryPropagate(ExprId),
    Await {
        expr: ExprId,
    },
    Cast {
        expr: ExprId,
        ty: TypeId,
    },
    Spawn(Block),
    Unsafe(Block),
    InlineRust(Symbol),
    Error,
}
